//! Public extension contracts shared by T-SQL parser pipeline stages.
//!
//! This crate contains interfaces and cross-stage values only. Concrete
//! implementations live in `tsql-lexer` and `tsql-engine`, while `tsql-parser`
//! provides the usual composition. Implementations can be substituted at
//! lexer, parser, or generator boundaries without depending on parser-private
//! state.
//!
//! Every stage receives the same [`Source`] and [`Dialect`] on a pipeline
//! invocation. Spans are byte offsets into `Source::text`; plugins must preserve
//! a complete, ordered token stream from offset zero through source length,
//! including trivia and EOF. Recoverable syntax and lexical problems belong in
//! diagnostics. [`EngineError`] is reserved for invalid stage input,
//! infrastructure failures, and behavior explicitly outside a stage's
//! supported profile.
//!
//! To walk a parsed tree:
//!
//! ```
//! use tsql_api::{walk_script, AstVisitor};
//! use tsql_model::{Identifier, Script};
//!
//! #[derive(Default)]
//! struct Counter(usize);
//!
//! impl AstVisitor for Counter {
//!     fn visit_identifier(&mut self, _identifier: &Identifier) {
//!         self.0 += 1;
//!     }
//! }
//!
//! let mut visitor = Counter::default();
//! walk_script(&mut visitor, &Script::empty());
//! assert_eq!(visitor.0, 0);
//! ```

#![warn(missing_docs)]

use std::error::Error;
use std::fmt::{self, Display, Formatter};

use tsql_model::{
    Alias, Assignment, Batch, BlockStatement, ColumnDefinition, CommonTableExpression,
    CursorStatement, DataType, DdlObject, DdlOption, DdlStatement, Declaration, DeclareStatement,
    DeleteStatement, Diagnostic, Dialect, DmlTarget, ExecuteArgument, ExecuteSource,
    ExecuteStatement, Expression, FromSource, FunctionCall, GoSeparator, GotoStatement, Identifier,
    IfStatement, InValues, IndexDefinition, InsertSource, InsertStatement, InsertValueRow,
    JoinCondition, LabelStatement, Literal, MergeAction, MergeStatement, MergeWhenClause, Name,
    OffsetFetch, OrderByItem, OutputClause, OutputTarget, PartitionRange, PeriodDefinition,
    Permission, PermissionStatement, PermissionTarget, PrincipalDefinition, PrintStatement,
    ProcedureParameter, ProgramDefinition, QueryOption, RaiserrorStatement, ReturnStatement,
    SchemaDefinition, Script, SelectItem, SelectStatement, SequenceDefinition, SetOperand,
    SetStatement, Source, SpecializedBody, SpecializedStatement, SpecializedToken, Statement,
    SynonymDefinition, TableConstraint, TableDefinition, TableElement, TableOperation,
    ThrowStatement, Token, TopClause, TransactionStatement, TriggerDefinition, TryCatchStatement,
    TypeDefinition, UpdateStatement, VectorSearchTable, ViewDefinition, WaitForStatement,
    WhileStatement, WindowFrame, WindowFrameBound, WindowSpecification, WithClause,
};

#[derive(Clone, Debug, Eq, PartialEq)]
/// Error returned when a stage cannot produce an output for the requested
/// operation.
pub enum EngineError {
    /// The named capability is intentionally outside the implementation.
    Unsupported(&'static str),
    /// The source, dialect, AST, or cross-stage input violates a contract.
    InvalidInput(String),
}

impl Display for EngineError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported(component) => write!(formatter, "unsupported: {component}"),
            Self::InvalidInput(message) => write!(formatter, "invalid input: {message}"),
        }
    }
}

impl Error for EngineError {}

#[derive(Clone, Debug, Eq, PartialEq)]
/// Output from lexical analysis, including recoverable lexical diagnostics.
///
/// `tokens` is ordered and must cover the complete source exactly when token
/// spelling and leading trivia are reconstructed. An EOF token is expected at
/// the source length for the default parser.
pub struct LexOutput {
    /// Tokens in source order, ending in an EOF token.
    pub tokens: Vec<Token>,
    /// Lexical diagnostics accumulated in source order.
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
/// Output from syntax analysis.
pub struct ParseOutput {
    /// Batch-first AST, which may contain explicit recovery nodes.
    pub script: Script,
    /// Ordered lexical and parser diagnostics; empty does not require checking
    /// source spans because stage contracts already validate their shape.
    pub diagnostics: Vec<Diagnostic>,
}

/// Contract for converting source text and dialect into tokens.
pub trait Lexer: Send + Sync {
    /// Returns a stable name for diagnostics and configured-stage reporting.
    fn name(&self) -> &'static str;

    /// Lexes a source with the selected dialect.
    ///
    /// # Errors
    ///
    /// Returns an error when the source cannot be processed or the implementation
    /// is not available.
    fn lex(&self, source: &Source, dialect: &Dialect) -> Result<LexOutput, EngineError>;
}

/// Contract for converting a complete lexical result into an AST.
pub trait Parser: Send + Sync {
    /// Returns a stable name for diagnostics and configured-stage reporting.
    fn name(&self) -> &'static str;

    /// Parses lexed input for a source and dialect.
    ///
    /// # Errors
    ///
    /// Returns an error for infrastructure failure or unsupported parser behavior.
    fn parse(
        &self,
        source: &Source,
        dialect: &Dialect,
        lexed: LexOutput,
    ) -> Result<ParseOutput, EngineError>;
}

/// Contract for rendering a syntax tree for a dialect.
pub trait Generator: Send + Sync {
    /// Returns a stable name for diagnostics and configured-stage reporting.
    fn name(&self) -> &'static str;

    /// Generates SQL for a syntax tree and dialect.
    ///
    /// # Errors
    ///
    /// Returns an error when the dialect or syntax is unsupported.
    fn generate(&self, script: &Script, dialect: &Dialect) -> Result<String, EngineError>;
}

/// Read-only callbacks for a deterministic pre-order AST traversal.
///
/// Every callback is a no-op by default, so a visitor can override only the
/// nodes it needs. [`walk_script`] invokes a node callback before its
/// descendants and visits batches, statements, and fields in model order.
/// Optional values and vector elements are skipped when absent. Traversal does
/// not revisit the lexer token or trivia streams and does not mutate the AST.
pub trait AstVisitor {
    /// Called for the root script before its batches.
    fn visit_script(&mut self, _script: &Script) {}

    /// Called when entering a batch, before any statements.
    fn visit_batch(&mut self, _batch: &Batch) {}

    /// Called for a batch's trailing `GO` separator.
    fn visit_go_separator(&mut self, _separator: &GoSeparator) {}

    /// Called for every statement before its variant-specific callback.
    fn visit_statement(&mut self, _statement: &Statement) {}

    /// Called for an explicit empty/semicolon statement boundary.
    fn visit_empty_statement(&mut self, _statement: &Statement) {}

    /// Called for a parser recovery statement.
    fn visit_error_statement(&mut self, _statement: &Statement) {}

    /// Called for a compatibility unknown-statement marker.
    fn visit_unknown_statement(&mut self, _statement: &Statement) {}

    /// Called before traversing a SELECT statement.
    fn visit_select_statement(&mut self, _statement: &SelectStatement) {}

    /// Called before traversing an INSERT statement.
    fn visit_insert_statement(&mut self, _statement: &InsertStatement) {}

    /// Called before traversing an UPDATE statement.
    fn visit_update_statement(&mut self, _statement: &UpdateStatement) {}

    /// Called before traversing a DELETE statement.
    fn visit_delete_statement(&mut self, _statement: &DeleteStatement) {}

    /// Called before traversing a MERGE statement.
    fn visit_merge_statement(&mut self, _statement: &MergeStatement) {}

    /// Called before traversing a MERGE `WHEN` clause.
    fn visit_merge_when_clause(&mut self, _clause: &MergeWhenClause) {}

    /// Called before traversing a MERGE action.
    fn visit_merge_action(&mut self, _action: &MergeAction) {}

    /// Called before traversing a DECLARE statement.
    fn visit_declare_statement(&mut self, _statement: &DeclareStatement) {}
    /// Called before traversing one declaration.
    fn visit_declaration(&mut self, _declaration: &Declaration) {}
    /// Called before traversing a SET statement.
    fn visit_set_statement(&mut self, _statement: &SetStatement) {}
    /// Called before traversing a PRINT statement.
    fn visit_print_statement(&mut self, _statement: &PrintStatement) {}
    /// Called before traversing a RETURN statement.
    fn visit_return_statement(&mut self, _statement: &ReturnStatement) {}
    /// Called before traversing a BEGIN/END block.
    fn visit_block_statement(&mut self, _statement: &BlockStatement) {}
    /// Called before traversing an IF statement.
    fn visit_if_statement(&mut self, _statement: &IfStatement) {}
    /// Called before traversing a WHILE statement.
    fn visit_while_statement(&mut self, _statement: &WhileStatement) {}
    /// Called for a BREAK statement.
    fn visit_break_statement(&mut self, _statement: &Statement) {}
    /// Called for a CONTINUE statement.
    fn visit_continue_statement(&mut self, _statement: &Statement) {}
    /// Called before traversing a TRY/CATCH statement.
    fn visit_try_catch_statement(&mut self, _statement: &TryCatchStatement) {}
    /// Called before traversing a THROW statement.
    fn visit_throw_statement(&mut self, _statement: &ThrowStatement) {}
    /// Called before traversing a RAISERROR statement.
    fn visit_raiserror_statement(&mut self, _statement: &RaiserrorStatement) {}
    /// Called before traversing a transaction statement.
    fn visit_transaction_statement(&mut self, _statement: &TransactionStatement) {}
    /// Called before traversing a conversation timer's handle and timeout.
    fn visit_begin_conversation_timer_statement(
        &mut self,
        _statement: &tsql_model::BeginConversationTimerStatement,
    ) {
    }

    /// Called before traversing a WAITFOR statement.
    fn visit_wait_for_statement(&mut self, _statement: &WaitForStatement) {}
    /// Called before traversing a GOTO statement.
    fn visit_goto_statement(&mut self, _statement: &GotoStatement) {}
    /// Called for a label declaration.
    fn visit_label_statement(&mut self, _statement: &LabelStatement) {}
    /// Called before traversing an EXECUTE statement.
    fn visit_execute_statement(&mut self, _statement: &ExecuteStatement) {}
    /// Called before traversing a cursor statement.
    fn visit_cursor_statement(&mut self, _statement: &CursorStatement) {}
    /// Called before traversing a DDL statement.
    fn visit_ddl_statement(&mut self, _statement: &DdlStatement) {}
    /// Called before traversing a DDL object definition.
    fn visit_ddl_object(&mut self, _object: &DdlObject) {}
    /// Called for a schema definition.
    fn visit_schema_definition(&mut self, _definition: &SchemaDefinition) {}
    /// Called before traversing a table definition.
    fn visit_table_definition(&mut self, _definition: &TableDefinition) {}
    /// Called before traversing a table element.
    fn visit_table_element(&mut self, _element: &TableElement) {}
    /// Called before traversing an ALTER TABLE operation.
    fn visit_table_operation(&mut self, _operation: &TableOperation) {}
    /// Called before traversing a column definition.
    fn visit_column_definition(&mut self, _definition: &ColumnDefinition) {}
    /// Called before traversing a table constraint.
    fn visit_table_constraint(&mut self, _constraint: &TableConstraint) {}
    /// Called for a temporal period definition.
    fn visit_period_definition(&mut self, _definition: &PeriodDefinition) {}
    /// Called before traversing an index definition.
    fn visit_index_definition(&mut self, _definition: &IndexDefinition) {}
    /// Called before traversing a view definition.
    fn visit_view_definition(&mut self, _definition: &ViewDefinition) {}
    /// Called for a synonym definition.
    fn visit_synonym_definition(&mut self, _definition: &SynonymDefinition) {}
    /// Called before traversing a sequence definition.
    fn visit_sequence_definition(&mut self, _definition: &SequenceDefinition) {}
    /// Called before traversing a stored-program definition.
    fn visit_program_definition(&mut self, _definition: &ProgramDefinition) {}
    /// Called before traversing a procedure or function parameter.
    fn visit_procedure_parameter(&mut self, _parameter: &ProcedureParameter) {}
    /// Called before traversing a trigger definition.
    fn visit_trigger_definition(&mut self, _definition: &TriggerDefinition) {}
    /// Called before traversing a type definition.
    fn visit_type_definition(&mut self, _definition: &TypeDefinition) {}
    /// Called before traversing a security-principal definition.
    fn visit_principal_definition(&mut self, _definition: &PrincipalDefinition) {}
    /// Called before traversing a DDL option and its nested options.
    fn visit_ddl_option(&mut self, _option: &DdlOption) {}
    /// Called before traversing a permission statement.
    fn visit_permission_statement(&mut self, _statement: &PermissionStatement) {}
    /// Called before traversing one permission.
    fn visit_permission(&mut self, _permission: &Permission) {}
    /// Called before traversing a permission target.
    fn visit_permission_target(&mut self, _target: &PermissionTarget) {}
    /// Called before traversing a specialized utility statement.
    fn visit_specialized_statement(&mut self, _statement: &SpecializedStatement) {}
    /// Called for a token retained in a specialized statement.
    fn visit_specialized_token(&mut self, _token: &SpecializedToken) {}
    /// Called for each partition range of `TRUNCATE TABLE ... WITH (PARTITIONS ...)`.
    fn visit_partition_range(&mut self, _range: &PartitionRange) {}

    /// Called before traversing a DML target.
    fn visit_dml_target(&mut self, _target: &DmlTarget) {}

    /// Called before traversing an assignment.
    fn visit_assignment(&mut self, _assignment: &Assignment) {}

    /// Called before traversing an OUTPUT clause.
    fn visit_output_clause(&mut self, _clause: &OutputClause) {}

    /// Called before traversing an OUTPUT destination.
    fn visit_output_target(&mut self, _target: &OutputTarget) {}

    /// Called before traversing an INSERT source.
    fn visit_insert_source(&mut self, _source: &InsertSource) {}

    /// Called before traversing one INSERT VALUES row.
    fn visit_insert_value_row(&mut self, _row: &InsertValueRow) {}

    /// Called before traversing an EXECUTE source.
    fn visit_execute_source(&mut self, _source: &ExecuteSource) {}

    /// Called before traversing an EXECUTE argument.
    fn visit_execute_argument(&mut self, _argument: &ExecuteArgument) {}

    /// Called before traversing a CTE WITH clause.
    fn visit_with_clause(&mut self, _clause: &WithClause) {}

    /// Called before traversing a common table expression.
    fn visit_common_table_expression(&mut self, _cte: &CommonTableExpression) {}

    /// Called before traversing a TOP clause.
    fn visit_top_clause(&mut self, _clause: &TopClause) {}

    /// Called before traversing a SELECT projection item.
    fn visit_select_item(&mut self, _item: &SelectItem) {}

    /// Called for an alias.
    fn visit_alias(&mut self, _alias: &Alias) {}

    /// Called before traversing a FROM source.
    fn visit_from_source(&mut self, _source: &FromSource) {}

    /// Called before traversing an `OPENJSON` source.
    fn visit_open_json_source(&mut self, _source: &tsql_model::OpenJsonSource) {}

    /// Called before traversing one `OPENJSON ... WITH` column definition.
    fn visit_open_json_column(&mut self, _column: &tsql_model::OpenJsonColumn) {}

    /// Called before traversing a join condition.
    fn visit_join_condition(&mut self, _condition: &JoinCondition) {}

    /// Called before traversing an ORDER BY item.
    fn visit_order_by_item(&mut self, _item: &OrderByItem) {}

    /// Called before traversing an OFFSET/FETCH clause.
    fn visit_offset_fetch(&mut self, _offset_fetch: &OffsetFetch) {}

    /// Called before traversing a set-operation operand.
    fn visit_set_operand(&mut self, _operand: &SetOperand) {}

    /// Called before traversing a query option.
    fn visit_query_option(&mut self, _option: &QueryOption) {}

    /// Called before traversing an expression and its child expressions.
    fn visit_expression(&mut self, _expression: &Expression) {}

    /// Called for a literal expression.
    fn visit_literal(&mut self, _literal: &Literal) {}

    /// Called before traversing a function call.
    fn visit_function_call(&mut self, _function: &FunctionCall) {}

    /// Called before traversing a JSON constructor.
    fn visit_json_constructor(&mut self, _constructor: &tsql_model::JsonConstructor) {}

    /// Called before traversing a data type.
    fn visit_data_type(&mut self, _data_type: &DataType) {}

    /// Called before traversing an analytic window specification.
    fn visit_window_specification(&mut self, _window: &WindowSpecification) {}

    /// Called before traversing a window frame.
    fn visit_window_frame(&mut self, _frame: &WindowFrame) {}

    /// Called before traversing a window-frame bound.
    fn visit_window_frame_bound(&mut self, _bound: &WindowFrameBound) {}

    /// Called before traversing the identifiers in a multipart name.
    fn visit_name(&mut self, _name: &Name) {}

    /// Called for an identifier leaf in the AST.
    fn visit_identifier(&mut self, _identifier: &Identifier) {}
}

/// Walks a script and all reachable semantic AST children in pre-order.
///
/// Recovery [`Statement::Error`] and unsupported marker nodes are visited
/// through their dedicated callbacks. Source tokens and leading trivia are not
/// part of the walk.
pub fn walk_script(visitor: &mut dyn AstVisitor, script: &Script) {
    visitor.visit_script(script);
    for batch in &script.batches {
        walk_batch(visitor, batch);
    }
}

fn walk_batch(visitor: &mut dyn AstVisitor, batch: &Batch) {
    visitor.visit_batch(batch);
    for statement in &batch.statements {
        walk_statement(visitor, statement);
    }
    if let Some(separator) = &batch.separator {
        visitor.visit_go_separator(separator);
    }
}

#[allow(clippy::too_many_lines)]
fn walk_statement(visitor: &mut dyn AstVisitor, statement: &Statement) {
    visitor.visit_statement(statement);
    match statement {
        Statement::Empty { .. } => visitor.visit_empty_statement(statement),
        Statement::Error { .. } => visitor.visit_error_statement(statement),
        Statement::Unknown { .. } => visitor.visit_unknown_statement(statement),
        Statement::Select(select) => walk_select_statement(visitor, select),
        Statement::Insert(insert) => walk_insert_statement(visitor, insert),
        Statement::Update(update) => walk_update_statement(visitor, update),
        Statement::Delete(delete) => walk_delete_statement(visitor, delete),
        Statement::Merge(merge) => walk_merge_statement(visitor, merge),
        Statement::Declare(statement) => walk_declare_statement(visitor, statement),
        Statement::Set(statement) => {
            visitor.visit_set_statement(statement);
            visitor.visit_identifier(&statement.target);
            walk_expression(visitor, &statement.value);
        }
        Statement::Print(statement) => {
            visitor.visit_print_statement(statement);
            walk_expression(visitor, &statement.value);
        }
        Statement::Return(statement) => {
            visitor.visit_return_statement(statement);
            if let Some(value) = &statement.value {
                walk_expression(visitor, value);
            }
        }
        Statement::Block(statement) => walk_block_statement(visitor, statement),
        Statement::If(statement) => {
            visitor.visit_if_statement(statement);
            walk_expression(visitor, &statement.condition);
            walk_statement(visitor, &statement.then_branch);
            if let Some(otherwise) = &statement.else_branch {
                walk_statement(visitor, otherwise);
            }
        }
        Statement::While(statement) => {
            visitor.visit_while_statement(statement);
            walk_expression(visitor, &statement.condition);
            walk_statement(visitor, &statement.body);
        }
        Statement::Break { .. } => visitor.visit_break_statement(statement),
        Statement::Continue { .. } => visitor.visit_continue_statement(statement),
        Statement::TryCatch(statement) => {
            visitor.visit_try_catch_statement(statement);
            walk_block_statement(visitor, &statement.try_block);
            walk_block_statement(visitor, &statement.catch_block);
        }
        Statement::Throw(statement) => {
            visitor.visit_throw_statement(statement);
            for value in [
                statement.error_number.as_ref(),
                statement.message.as_ref(),
                statement.state.as_ref(),
            ]
            .into_iter()
            .flatten()
            {
                walk_expression(visitor, value);
            }
        }
        Statement::Raiserror(statement) => {
            visitor.visit_raiserror_statement(statement);
            walk_expression(visitor, &statement.message);
            walk_expression(visitor, &statement.severity);
            walk_expression(visitor, &statement.state);
            for argument in &statement.arguments {
                walk_expression(visitor, argument);
            }
            for option in &statement.options {
                visitor.visit_identifier(option);
            }
        }
        Statement::Transaction(statement) => {
            visitor.visit_transaction_statement(statement);
            if let Some(name) = &statement.name {
                visitor.visit_identifier(name);
            }
            if let Some(description) = statement
                .mark
                .as_ref()
                .and_then(|mark| mark.description.as_ref())
            {
                walk_expression(visitor, description);
            }
        }
        Statement::WaitFor(statement) => {
            visitor.visit_wait_for_statement(statement);
            walk_expression(visitor, &statement.value);
        }
        Statement::BeginConversationTimer(statement) => {
            visitor.visit_begin_conversation_timer_statement(statement);
            walk_expression(visitor, &statement.handle);
            walk_expression(visitor, &statement.timeout);
        }
        Statement::Goto(statement) => {
            visitor.visit_goto_statement(statement);
            visitor.visit_identifier(&statement.label);
        }
        Statement::Label(statement) => {
            visitor.visit_label_statement(statement);
            visitor.visit_identifier(&statement.label);
        }
        Statement::Execute(statement) => walk_execute_statement(visitor, statement),
        Statement::Cursor(statement) => {
            visitor.visit_cursor_statement(statement);
            match statement {
                CursorStatement::Action { name, .. } => visitor.visit_identifier(name),
                CursorStatement::Fetch {
                    offset, name, into, ..
                } => {
                    if let Some(offset) = offset {
                        walk_expression(visitor, offset);
                    }
                    visitor.visit_identifier(name);
                    for variable in into {
                        visitor.visit_identifier(variable);
                    }
                }
            }
        }
        Statement::Ddl(statement) => walk_ddl_statement(visitor, statement),
        Statement::Permission(statement) => walk_permission_statement(visitor, statement),
        Statement::Specialized(statement) => {
            visitor.visit_specialized_statement(statement);
            match &statement.body {
                SpecializedBody::Tokens { tokens, .. } => {
                    for token in tokens {
                        visitor.visit_specialized_token(token);
                    }
                }
                SpecializedBody::Use { database } => visitor.visit_identifier(database),
                SpecializedBody::TruncateTable { table, partitions } => {
                    walk_name(visitor, table);
                    for range in partitions {
                        visitor.visit_partition_range(range);
                        walk_expression(visitor, &range.from);
                        if let Some(to) = &range.to {
                            walk_expression(visitor, to);
                        }
                    }
                }
            }
        }
    }
}

#[allow(clippy::too_many_lines)]
fn walk_ddl_statement(visitor: &mut dyn AstVisitor, statement: &DdlStatement) {
    visitor.visit_ddl_statement(statement);
    visitor.visit_ddl_object(&statement.object);
    for name in &statement.additional_names {
        walk_name(visitor, name);
    }
    match &statement.object {
        DdlObject::Schema(definition) => {
            visitor.visit_schema_definition(definition);
            walk_name(visitor, &definition.name);
            if let Some(owner) = &definition.authorization {
                walk_name(visitor, owner);
            }
            if let Some(transfer) = &definition.transfer {
                if let Some(class) = &transfer.class {
                    visitor.visit_identifier(class);
                }
                walk_name(visitor, &transfer.target);
            }
        }
        DdlObject::Table(definition) => {
            visitor.visit_table_definition(definition);
            walk_name(visitor, &definition.name);
            for element in &definition.elements {
                walk_table_element(visitor, element);
            }
            for operation in &definition.operations {
                walk_table_operation(visitor, operation);
            }
            for option in &definition.options {
                walk_ddl_option(visitor, option);
            }
        }
        DdlObject::Index(definition) => {
            visitor.visit_index_definition(definition);
            visitor.visit_identifier(&definition.name);
            if let Some(table) = &definition.table {
                walk_name(visitor, table);
            }
            for column in &definition.columns {
                walk_expression(visitor, &column.expression);
            }
            for column in &definition.include {
                visitor.visit_identifier(column);
            }
            for column in &definition.drop_columns {
                visitor.visit_identifier(column);
            }
            if let Some(predicate) = &definition.predicate {
                walk_expression(visitor, predicate);
            }
            for option in &definition.options {
                walk_ddl_option(visitor, option);
            }
        }
        DdlObject::View(definition) => {
            visitor.visit_view_definition(definition);
            walk_name(visitor, &definition.name);
            for column in &definition.columns {
                visitor.visit_identifier(column);
            }
            for option in &definition.options {
                walk_ddl_option(visitor, option);
            }
            if let Some(query) = &definition.query {
                walk_select_statement(visitor, query);
            }
        }
        DdlObject::Synonym(definition) => {
            visitor.visit_synonym_definition(definition);
            walk_name(visitor, &definition.name);
            if let Some(target) = &definition.target {
                walk_name(visitor, target);
            }
        }
        DdlObject::Sequence(definition) => {
            visitor.visit_sequence_definition(definition);
            walk_name(visitor, &definition.name);
            if let Some(data_type) = &definition.data_type {
                walk_data_type(visitor, data_type);
            }
            for option in &definition.options {
                walk_ddl_option(visitor, option);
            }
        }
        DdlObject::Program(definition) => {
            visitor.visit_program_definition(definition);
            walk_name(visitor, &definition.name);
            for parameter in &definition.parameters {
                visitor.visit_procedure_parameter(parameter);
                visitor.visit_identifier(&parameter.name);
                walk_data_type(visitor, &parameter.data_type);
                if let Some(default) = &parameter.default {
                    walk_expression(visitor, default);
                }
            }
            if let Some(returns) = &definition.returns {
                match returns {
                    tsql_model::ProgramReturn::Scalar(data_type) => {
                        walk_data_type(visitor, data_type);
                    }
                    tsql_model::ProgramReturn::Table(elements) => {
                        for element in elements {
                            walk_table_element(visitor, element);
                        }
                    }
                }
            }
            for option in &definition.options {
                walk_ddl_option(visitor, option);
            }
            for body in &definition.body {
                walk_statement(visitor, body);
            }
        }
        DdlObject::Trigger(definition) => {
            visitor.visit_trigger_definition(definition);
            walk_name(visitor, &definition.name);
            if let Some(target) = &definition.target {
                walk_name(visitor, target);
            }
            for event in &definition.events {
                visitor.visit_identifier(event);
            }
            for option in &definition.options {
                walk_ddl_option(visitor, option);
            }
            for body in &definition.body {
                walk_statement(visitor, body);
            }
        }
        DdlObject::Type(definition) => {
            visitor.visit_type_definition(definition);
            walk_name(visitor, &definition.name);
            if let Some(data_type) = &definition.data_type {
                walk_data_type(visitor, data_type);
            }
            for element in &definition.table {
                walk_table_element(visitor, element);
            }
            for option in &definition.options {
                walk_ddl_option(visitor, option);
            }
        }
        DdlObject::Principal(definition) => {
            visitor.visit_principal_definition(definition);
            walk_name(visitor, &definition.name);
            for option in &definition.options {
                walk_ddl_option(visitor, option);
            }
        }
    }
}

fn walk_table_element(visitor: &mut dyn AstVisitor, element: &TableElement) {
    visitor.visit_table_element(element);
    match element {
        TableElement::Column(column) => {
            visitor.visit_column_definition(column);
            visitor.visit_identifier(&column.name);
            if let Some(data_type) = &column.data_type {
                walk_data_type(visitor, data_type);
            }
            if let Some(computed) = &column.computed {
                walk_expression(visitor, computed);
            }
            if let Some(identity) = &column.identity {
                if let Some(seed) = &identity.seed {
                    walk_expression(visitor, seed);
                }
                if let Some(increment) = &identity.increment {
                    walk_expression(visitor, increment);
                }
            }
            if let Some(collation) = &column.collation {
                walk_name(visitor, collation);
            }
            for constraint in &column.constraints {
                walk_table_constraint(visitor, constraint);
            }
            for option in &column.options {
                walk_ddl_option(visitor, option);
            }
        }
        TableElement::Constraint(constraint) => walk_table_constraint(visitor, constraint),
        TableElement::Period(period) => {
            visitor.visit_period_definition(period);
            visitor.visit_identifier(&period.name);
            visitor.visit_identifier(&period.start);
            visitor.visit_identifier(&period.end);
        }
    }
}

fn walk_table_constraint(visitor: &mut dyn AstVisitor, constraint: &TableConstraint) {
    visitor.visit_table_constraint(constraint);
    if let Some(name) = &constraint.name {
        visitor.visit_identifier(name);
    }
    match &constraint.kind {
        tsql_model::TableConstraintKind::PrimaryKey {
            columns, options, ..
        }
        | tsql_model::TableConstraintKind::Unique {
            columns, options, ..
        } => {
            for column in columns {
                walk_expression(visitor, &column.expression);
            }
            for option in options {
                walk_ddl_option(visitor, option);
            }
        }
        tsql_model::TableConstraintKind::ForeignKey {
            columns,
            referenced_table,
            referenced_columns,
            options,
        } => {
            for column in columns {
                visitor.visit_identifier(column);
            }
            walk_name(visitor, referenced_table);
            for column in referenced_columns {
                visitor.visit_identifier(column);
            }
            for option in options {
                walk_ddl_option(visitor, option);
            }
        }
        tsql_model::TableConstraintKind::Check { expression, .. }
        | tsql_model::TableConstraintKind::Default { expression, .. } => {
            walk_expression(visitor, expression);
        }
        tsql_model::TableConstraintKind::Connection { from, to } => {
            walk_name(visitor, from);
            walk_name(visitor, to);
        }
    }
}

fn walk_table_operation(visitor: &mut dyn AstVisitor, operation: &TableOperation) {
    visitor.visit_table_operation(operation);
    match operation {
        TableOperation::Add(elements) => {
            for element in elements {
                walk_table_element(visitor, element);
            }
        }
        TableOperation::AlterColumn(column) => {
            walk_table_element(visitor, &TableElement::Column(column.clone()));
        }
        TableOperation::DropColumn { columns, .. } => {
            for column in columns {
                walk_name(visitor, column);
            }
        }
        TableOperation::DropConstraint { constraints, .. } => {
            for constraint in constraints {
                walk_name(visitor, constraint);
            }
        }
        TableOperation::AddConstraint(constraint) => {
            walk_table_constraint(visitor, constraint);
        }
        TableOperation::WithCheck { constraint, .. } => {
            if let Some(constraint) = constraint {
                walk_name(visitor, constraint);
            }
        }
    }
}

fn walk_ddl_option(visitor: &mut dyn AstVisitor, option: &DdlOption) {
    visitor.visit_ddl_option(option);
    for word in &option.words {
        visitor.visit_identifier(word);
    }
    if let Some(value) = &option.value {
        walk_expression(visitor, value);
    }
    for nested in &option.nested {
        walk_ddl_option(visitor, nested);
    }
}

fn walk_permission_statement(visitor: &mut dyn AstVisitor, statement: &PermissionStatement) {
    visitor.visit_permission_statement(statement);
    for permission in &statement.permissions {
        visitor.visit_permission(permission);
        visitor.visit_identifier(&permission.name);
        for column in &permission.columns {
            visitor.visit_identifier(column);
        }
    }
    if let Some(target) = &statement.target {
        visitor.visit_permission_target(target);
        if let Some(class) = &target.class {
            visitor.visit_identifier(class);
        }
        walk_name(visitor, &target.name);
    }
    for principal in &statement.principals {
        walk_name(visitor, principal);
    }
    if let Some(principal) = &statement.as_principal {
        walk_name(visitor, principal);
    }
}

fn walk_data_type(visitor: &mut dyn AstVisitor, data_type: &DataType) {
    visitor.visit_data_type(data_type);
    walk_name(visitor, &data_type.name);
    for modifier in data_type.modifiers.iter() {
        walk_name(visitor, modifier);
    }
    for argument in &data_type.arguments {
        walk_expression(visitor, argument);
    }
}

fn walk_block_statement(visitor: &mut dyn AstVisitor, block: &BlockStatement) {
    visitor.visit_block_statement(block);
    for statement in &block.statements {
        walk_statement(visitor, statement);
    }
}

fn walk_declare_statement(visitor: &mut dyn AstVisitor, statement: &DeclareStatement) {
    visitor.visit_declare_statement(statement);
    for declaration in &statement.declarations {
        visitor.visit_declaration(declaration);
        match declaration {
            Declaration::Variable {
                name,
                data_type,
                value,
                ..
            } => {
                visitor.visit_identifier(name);
                if let Some(data_type) = data_type {
                    visitor.visit_data_type(data_type);
                    walk_name(visitor, &data_type.name);
                    for argument in &data_type.arguments {
                        walk_expression(visitor, argument);
                    }
                }
                if let Some(value) = value {
                    walk_expression(visitor, value);
                }
            }
            Declaration::Cursor { name, query, .. } => {
                visitor.visit_identifier(name);
                if let Some(query) = query {
                    walk_select_statement(visitor, query);
                }
            }
        }
    }
}

fn walk_execute_source(visitor: &mut dyn AstVisitor, source: &ExecuteSource) {
    visitor.visit_execute_source(source);
    match &source.target {
        tsql_model::ExecuteTarget::Procedure(name) => walk_name(visitor, name),
        tsql_model::ExecuteTarget::Dynamic(expression) => walk_expression(visitor, expression),
    }
    for argument in &source.arguments {
        visitor.visit_execute_argument(argument);
        if let Some(parameter) = &argument.parameter {
            visitor.visit_identifier(parameter);
        }
        walk_expression(visitor, &argument.value);
    }
    if let Some(server) = &source.at_server {
        walk_name(visitor, server);
    }
}

fn walk_execute_statement(visitor: &mut dyn AstVisitor, statement: &ExecuteStatement) {
    visitor.visit_execute_statement(statement);
    if let Some(status) = &statement.return_status {
        visitor.visit_identifier(status);
    }
    walk_execute_source(visitor, &statement.source);
}

fn walk_insert_statement(visitor: &mut dyn AstVisitor, statement: &InsertStatement) {
    visitor.visit_insert_statement(statement);
    if let Some(with_clause) = &statement.with_clause {
        walk_with_clause(visitor, with_clause);
    }
    if let Some(top) = &statement.top {
        visitor.visit_top_clause(top);
        walk_expression(visitor, &top.expression);
    }
    walk_name(visitor, &statement.target);
    for column in &statement.columns {
        visitor.visit_identifier(column);
    }
    if let Some(output) = &statement.output {
        visitor.visit_output_clause(output);
        for item in &output.items {
            visitor.visit_select_item(item);
            if let Some(assignment) = &item.assignment {
                visitor.visit_identifier(assignment);
            }
            walk_expression(visitor, &item.expression);
            if let Some(alias) = &item.alias {
                walk_alias(visitor, alias);
            }
        }
        if let Some(target) = &output.into {
            visitor.visit_output_target(target);
            walk_name(visitor, &target.name);
            for column in &target.columns {
                visitor.visit_identifier(column);
            }
        }
    }
    visitor.visit_insert_source(&statement.source);
    match &statement.source {
        InsertSource::Values { rows, .. } => {
            for row in rows {
                visitor.visit_insert_value_row(row);
                for value in &row.values {
                    walk_expression(visitor, value);
                }
            }
        }
        InsertSource::DefaultValues { .. } => {}
        InsertSource::Select(select) => walk_select_statement(visitor, select),
        InsertSource::Execute(execute) => {
            walk_execute_source(visitor, execute);
        }
    }
    for option in &statement.option {
        walk_query_option(visitor, option);
    }
}

fn walk_dml_target(visitor: &mut dyn AstVisitor, target: &DmlTarget) {
    visitor.visit_dml_target(target);
    walk_name(visitor, &target.name);
    if let Some(alias) = &target.alias {
        walk_alias(visitor, alias);
    }
    for hint in &target.hints {
        walk_query_option(visitor, hint);
    }
}

fn walk_output_clause(visitor: &mut dyn AstVisitor, output: &OutputClause) {
    visitor.visit_output_clause(output);
    for item in &output.items {
        visitor.visit_select_item(item);
        if let Some(assignment) = &item.assignment {
            visitor.visit_identifier(assignment);
        }
        walk_expression(visitor, &item.expression);
        if let Some(alias) = &item.alias {
            walk_alias(visitor, alias);
        }
    }
    if let Some(target) = &output.into {
        visitor.visit_output_target(target);
        walk_name(visitor, &target.name);
        for column in &target.columns {
            visitor.visit_identifier(column);
        }
    }
}

fn walk_update_statement(visitor: &mut dyn AstVisitor, statement: &UpdateStatement) {
    visitor.visit_update_statement(statement);
    if let Some(with_clause) = &statement.with_clause {
        walk_with_clause(visitor, with_clause);
    }
    if let Some(top) = &statement.top {
        visitor.visit_top_clause(top);
        walk_expression(visitor, &top.expression);
    }
    walk_dml_target(visitor, &statement.target);
    for assignment in &statement.assignments {
        visitor.visit_assignment(assignment);
        walk_name(visitor, &assignment.target);
        walk_expression(visitor, &assignment.value);
    }
    if let Some(output) = &statement.output {
        walk_output_clause(visitor, output);
    }
    for from in &statement.from {
        walk_from_source(visitor, from);
    }
    if let Some(predicate) = &statement.where_clause {
        walk_expression(visitor, predicate);
    }
    for option in &statement.option {
        walk_query_option(visitor, option);
    }
}

fn walk_delete_statement(visitor: &mut dyn AstVisitor, statement: &DeleteStatement) {
    visitor.visit_delete_statement(statement);
    if let Some(with_clause) = &statement.with_clause {
        walk_with_clause(visitor, with_clause);
    }
    if let Some(top) = &statement.top {
        visitor.visit_top_clause(top);
        walk_expression(visitor, &top.expression);
    }
    walk_dml_target(visitor, &statement.target);
    if let Some(output) = &statement.output {
        walk_output_clause(visitor, output);
    }
    for from in &statement.from {
        walk_from_source(visitor, from);
    }
    if let Some(predicate) = &statement.where_clause {
        walk_expression(visitor, predicate);
    }
    for option in &statement.option {
        walk_query_option(visitor, option);
    }
}

fn walk_merge_statement(visitor: &mut dyn AstVisitor, statement: &MergeStatement) {
    visitor.visit_merge_statement(statement);
    if let Some(with_clause) = &statement.with_clause {
        walk_with_clause(visitor, with_clause);
    }
    if let Some(top) = &statement.top {
        visitor.visit_top_clause(top);
        walk_expression(visitor, &top.expression);
    }
    walk_dml_target(visitor, &statement.target);
    walk_from_source(visitor, &statement.source);
    walk_expression(visitor, &statement.on);
    for clause in &statement.when_clauses {
        visitor.visit_merge_when_clause(clause);
        if let Some(condition) = &clause.condition {
            walk_expression(visitor, condition);
        }
        visitor.visit_merge_action(&clause.action);
        match &clause.action {
            MergeAction::Update { assignments, .. } => {
                for assignment in assignments {
                    visitor.visit_assignment(assignment);
                    walk_name(visitor, &assignment.target);
                    walk_expression(visitor, &assignment.value);
                }
            }
            MergeAction::Insert {
                columns, values, ..
            } => {
                for column in columns {
                    visitor.visit_identifier(column);
                }
                for value in values {
                    walk_expression(visitor, value);
                }
            }
            MergeAction::Delete { .. } => {}
        }
    }
    if let Some(output) = &statement.output {
        walk_output_clause(visitor, output);
    }
    for option in &statement.option {
        walk_query_option(visitor, option);
    }
}

fn walk_with_clause(visitor: &mut dyn AstVisitor, with_clause: &WithClause) {
    visitor.visit_with_clause(with_clause);
    for cte in &with_clause.ctes {
        visitor.visit_common_table_expression(cte);
        visitor.visit_identifier(&cte.name);
        for column in &cte.columns {
            visitor.visit_identifier(column);
        }
        walk_select_statement(visitor, &cte.query);
    }
}

fn walk_select_statement(visitor: &mut dyn AstVisitor, statement: &SelectStatement) {
    visitor.visit_select_statement(statement);
    if let Some(with_clause) = &statement.with_clause {
        walk_with_clause(visitor, with_clause);
    }
    if let Some(top) = &statement.top {
        visitor.visit_top_clause(top);
        walk_expression(visitor, &top.expression);
    }
    for item in &statement.items {
        visitor.visit_select_item(item);
        if let Some(assignment) = &item.assignment {
            visitor.visit_identifier(assignment);
        }
        walk_expression(visitor, &item.expression);
        if let Some(alias) = &item.alias {
            walk_alias(visitor, alias);
        }
    }
    if let Some(into) = &statement.into {
        walk_name(visitor, into);
    }
    for from in &statement.from {
        walk_from_source(visitor, from);
    }
    if let Some(predicate) = &statement.where_clause {
        walk_expression(visitor, predicate);
    }
    for expression in &statement.group_by {
        walk_expression(visitor, expression);
    }
    if let Some(having) = &statement.having {
        walk_expression(visitor, having);
    }
    for operand in &statement.set_operands {
        visitor.visit_set_operand(operand);
        walk_select_statement(visitor, &operand.query);
    }
    for item in &statement.order_by {
        visitor.visit_order_by_item(item);
        walk_expression(visitor, &item.expression);
    }
    if let Some(offset_fetch) = &statement.offset_fetch {
        visitor.visit_offset_fetch(offset_fetch);
        walk_expression(visitor, &offset_fetch.offset);
        if let Some(fetch) = &offset_fetch.fetch {
            walk_expression(visitor, fetch);
        }
    }
    for option in &statement.option {
        walk_query_option(visitor, option);
    }
    if let Some(for_clause) = &statement.for_clause {
        for option in &for_clause.options {
            walk_query_option(visitor, option);
        }
    }
}

fn walk_alias(visitor: &mut dyn AstVisitor, alias: &Alias) {
    visitor.visit_alias(alias);
    visitor.visit_identifier(&alias.name);
}

fn walk_from_source(visitor: &mut dyn AstVisitor, source: &FromSource) {
    visitor.visit_from_source(source);
    match source {
        FromSource::Named {
            name, alias, hints, ..
        } => {
            walk_name(visitor, name);
            if let Some(alias) = alias {
                walk_alias(visitor, alias);
            }
            for hint in hints {
                walk_query_option(visitor, hint);
            }
        }
        FromSource::Derived {
            query,
            alias,
            columns,
            ..
        } => {
            walk_select_statement(visitor, query);
            walk_alias(visitor, alias);
            for column in columns {
                visitor.visit_identifier(column);
            }
        }
        FromSource::Function { .. } => walk_function_source(visitor, source),
        FromSource::Error { .. } => {}
        FromSource::VectorSearch { .. } => walk_vector_search_source(visitor, source),
        FromSource::OpenJson(open_json) => walk_open_json(visitor, open_json),
        FromSource::Values {
            rows,
            alias,
            columns,
            ..
        } => {
            for row in rows {
                visitor.visit_insert_value_row(row);
                for value in &row.values {
                    walk_expression(visitor, value);
                }
            }
            walk_alias(visitor, alias);
            for column in columns {
                visitor.visit_identifier(column);
            }
        }
        FromSource::Join {
            left,
            right,
            condition,
            ..
        } => {
            walk_from_source(visitor, left);
            walk_from_source(visitor, right);
            if let Some(condition) = condition {
                visitor.visit_join_condition(condition);
                match condition {
                    JoinCondition::On(expression) => walk_expression(visitor, expression),
                    JoinCondition::Using(names) => {
                        for name in names {
                            walk_name(visitor, name);
                        }
                    }
                }
            }
        }
        FromSource::Apply { left, right, .. } => {
            walk_from_source(visitor, left);
            walk_from_source(visitor, right);
        }
        FromSource::Pivot {
            source,
            aggregate,
            value,
            columns,
            alias,
            ..
        } => {
            walk_from_source(visitor, source);
            walk_expression(visitor, aggregate);
            walk_expression(visitor, value);
            for column in columns {
                walk_expression(visitor, column);
            }
            if let Some(alias) = alias {
                walk_alias(visitor, alias);
            }
        }
    }
}

fn walk_vector_search_source(visitor: &mut dyn AstVisitor, source: &FromSource) {
    let FromSource::VectorSearch {
        table,
        source_alias,
        column,
        similar_to,
        top_n,
        alias,
        ..
    } = source
    else {
        unreachable!("only vector-search sources use this traversal helper");
    };
    match table {
        VectorSearchTable::Named { name, hints } => {
            walk_name(visitor, name);
            for hint in hints {
                walk_query_option(visitor, hint);
            }
        }
        VectorSearchTable::Variable { .. } => {}
        VectorSearchTable::Function(function) => walk_function(visitor, function),
    }
    if let Some(source_alias) = source_alias {
        walk_alias(visitor, source_alias);
    }
    walk_name(visitor, column);
    walk_expression(visitor, similar_to);
    if let Some(top_n) = top_n {
        walk_expression(visitor, top_n);
    }
    if let Some(alias) = alias {
        walk_alias(visitor, alias);
    }
}

fn walk_function_source(visitor: &mut dyn AstVisitor, source: &FromSource) {
    let FromSource::Function {
        function,
        alias,
        schema,
        ..
    } = source
    else {
        unreachable!("only function sources use this traversal helper");
    };
    walk_function(visitor, function);
    for column in schema {
        walk_table_element(visitor, &TableElement::Column(column.clone()));
    }
    if let Some(alias) = alias {
        walk_alias(visitor, alias);
    }
}

fn walk_name(visitor: &mut dyn AstVisitor, name: &Name) {
    visitor.visit_name(name);
    for part in &name.parts {
        visitor.visit_identifier(part);
    }
}

/// Pending visit in the explicit work list that keeps expression traversal off
/// the call stack.
enum Step<'a> {
    Expression(&'a Expression),
    Name(&'a Name),
    DataType(&'a DataType),
    Window(&'a WindowSpecification),
    OrderByItem(&'a OrderByItem),
    Frame(&'a WindowFrame),
    FrameBound(&'a WindowFrameBound),
    Select(&'a SelectStatement),
    Tokens(&'a [SpecializedToken]),
}

/// Visits `root` and everything below it in the same pre-order as a recursive
/// walk, using a heap work list so expression depth never consumes call stack.
/// Only subquery boundaries recurse, one call per nested `SELECT`.
#[allow(clippy::too_many_lines)]
fn walk_expression(visitor: &mut dyn AstVisitor, root: &Expression) {
    let mut pending = vec![Step::Expression(root)];
    let mut children: Vec<Step<'_>> = Vec::new();
    while let Some(step) = pending.pop() {
        match step {
            Step::Expression(expression) => {
                visitor.visit_expression(expression);
                expand_expression(visitor, expression, &mut children);
            }
            Step::Name(name) => walk_name(visitor, name),
            Step::DataType(data_type) => {
                visitor.visit_data_type(data_type);
                walk_name(visitor, &data_type.name);
                children.extend(data_type.arguments.iter().map(Step::Expression));
            }
            Step::Window(window) => {
                visitor.visit_window_specification(window);
                children.extend(window.partition_by.iter().map(Step::Expression));
                children.extend(window.order_by.iter().map(Step::OrderByItem));
                children.extend(window.rows.iter().map(Step::Frame));
            }
            Step::OrderByItem(item) => {
                visitor.visit_order_by_item(item);
                children.push(Step::Expression(&item.expression));
            }
            Step::Frame(frame) => {
                visitor.visit_window_frame(frame);
                children.push(Step::FrameBound(&frame.start));
                children.extend(frame.end.iter().map(Step::FrameBound));
            }
            Step::FrameBound(bound) => {
                visitor.visit_window_frame_bound(bound);
                if let WindowFrameBound::Offset { expression, .. } = bound {
                    children.push(Step::Expression(expression));
                }
            }
            Step::Select(query) => walk_select_statement(visitor, query),
            Step::Tokens(tokens) => {
                for token in tokens {
                    visitor.visit_specialized_token(token);
                }
            }
        }
        pending.extend(children.drain(..).rev());
    }
}

#[allow(clippy::too_many_lines)]
fn expand_expression<'a>(
    visitor: &mut dyn AstVisitor,
    expression: &'a Expression,
    children: &mut Vec<Step<'a>>,
) {
    match expression {
        Expression::Literal(literal) => visitor.visit_literal(literal),
        Expression::Name(name) => children.push(Step::Name(name)),
        Expression::Variable { .. }
        | Expression::Wildcard {
            qualifier: None, ..
        } => {}
        Expression::Wildcard {
            qualifier: Some(qualifier),
            ..
        } => children.push(Step::Name(qualifier)),
        Expression::Unary { operand, .. } => children.push(Step::Expression(operand)),
        Expression::Binary { left, right, .. } | Expression::IsDistinctFrom { left, right, .. } => {
            children.push(Step::Expression(left));
            children.push(Step::Expression(right));
        }
        Expression::Parenthesized { expression, .. } => {
            children.push(Step::Expression(expression));
        }
        Expression::Function(function) => {
            visitor.visit_function_call(function);
            children.push(Step::Name(&function.name));
            children.extend(function.arguments.iter().map(Step::Expression));
            children.extend(function.over.iter().map(|window| Step::Window(window)));
            children.push(Step::Tokens(&function.specialized_tokens));
        }
        Expression::JsonConstructor(constructor) => {
            visitor.visit_json_constructor(constructor);
            match &constructor.values {
                tsql_model::JsonConstructorValues::Array(values) => {
                    children.extend(values.iter().map(Step::Expression));
                }
                tsql_model::JsonConstructorValues::Object(pairs) => {
                    for (key, value) in pairs {
                        children.push(Step::Expression(key));
                        children.push(Step::Expression(value));
                    }
                }
            }
        }
        Expression::FullTextPredicate(predicate) => {
            match &predicate.target {
                tsql_model::FullTextTarget::Column(column) => walk_name(visitor, column),
                tsql_model::FullTextTarget::Columns(columns) => {
                    for column in columns {
                        walk_name(visitor, column);
                    }
                }
                tsql_model::FullTextTarget::Wildcard(qualifier) => {
                    if let Some(qualifier) = qualifier {
                        walk_name(visitor, qualifier);
                    }
                }
                tsql_model::FullTextTarget::Property { column, property } => {
                    walk_name(visitor, column);
                    children.push(Step::Expression(property));
                }
            }
            children.push(Step::Expression(&predicate.search));
            children.extend(
                predicate
                    .language
                    .iter()
                    .map(|language| Step::Expression(language)),
            );
        }
        Expression::Case {
            operand,
            branches,
            else_result,
            ..
        } => {
            children.extend(operand.iter().map(|operand| Step::Expression(operand)));
            for branch in branches {
                children.push(Step::Expression(&branch.condition));
                children.push(Step::Expression(&branch.result));
            }
            children.extend(else_result.iter().map(|result| Step::Expression(result)));
        }
        Expression::Cast(cast) => {
            children.push(Step::Expression(&cast.expression));
            children.push(Step::DataType(&cast.data_type));
            children.extend(cast.style.iter().map(|style| Step::Expression(style)));
        }
        Expression::Is {
            expression, value, ..
        } => {
            children.push(Step::Expression(expression));
            children.push(Step::Expression(value));
        }
        Expression::In {
            expression, values, ..
        } => {
            children.push(Step::Expression(expression));
            match values {
                InValues::Expressions(expressions) => {
                    children.extend(expressions.iter().map(Step::Expression));
                }
                InValues::Subquery(query) => children.push(Step::Select(query)),
            }
        }
        Expression::Between {
            expression,
            lower,
            upper,
            ..
        } => {
            children.push(Step::Expression(expression));
            children.push(Step::Expression(lower));
            children.push(Step::Expression(upper));
        }
        Expression::Like {
            expression,
            pattern,
            escape,
            ..
        } => {
            children.push(Step::Expression(expression));
            children.push(Step::Expression(pattern));
            children.extend(escape.iter().map(|escape| Step::Expression(escape)));
        }
        Expression::Exists { query, .. } | Expression::Subquery { query, .. } => {
            children.push(Step::Select(query));
        }
        Expression::Match { tokens, .. } => {
            for token in tokens.iter() {
                visitor.visit_specialized_token(token);
            }
        }
        Expression::Collate {
            expression,
            collation,
            ..
        } => {
            children.push(Step::Expression(expression));
            children.push(Step::Name(collation));
        }
        Expression::AtTimeZone {
            expression,
            time_zone,
            ..
        } => {
            children.push(Step::Expression(expression));
            children.push(Step::Expression(time_zone));
        }
    }
}

fn walk_query_option(visitor: &mut dyn AstVisitor, option: &QueryOption) {
    visitor.visit_query_option(option);
    for word in &option.words {
        visitor.visit_identifier(word);
    }
    for argument in &option.arguments {
        walk_expression(visitor, argument);
    }
}

fn walk_function(visitor: &mut dyn AstVisitor, function: &FunctionCall) {
    visitor.visit_function_call(function);
    walk_name(visitor, &function.name);
    for argument in &function.arguments {
        walk_expression(visitor, argument);
    }
    if let Some(window) = &function.over {
        walk_window(visitor, window);
    }
    for token in function.specialized_tokens.iter() {
        visitor.visit_specialized_token(token);
    }
}

fn walk_window(visitor: &mut dyn AstVisitor, window: &WindowSpecification) {
    visitor.visit_window_specification(window);
    for expression in &window.partition_by {
        walk_expression(visitor, expression);
    }
    for item in &window.order_by {
        visitor.visit_order_by_item(item);
        walk_expression(visitor, &item.expression);
    }
    if let Some(frame) = &window.rows {
        visitor.visit_window_frame(frame);
        visitor.visit_window_frame_bound(&frame.start);
        if let WindowFrameBound::Offset { expression, .. } = &frame.start {
            walk_expression(visitor, expression);
        }
        if let Some(end) = &frame.end {
            visitor.visit_window_frame_bound(end);
            if let WindowFrameBound::Offset { expression, .. } = end {
                walk_expression(visitor, expression);
            }
        }
    }
}

fn walk_open_json(visitor: &mut dyn AstVisitor, open_json: &tsql_model::OpenJsonSource) {
    visitor.visit_open_json_source(open_json);
    visitor.visit_identifier(&open_json.name);
    walk_expression(visitor, &open_json.json);
    if let Some(path) = &open_json.path {
        walk_expression(visitor, path);
    }
    for column in &open_json.columns {
        visitor.visit_open_json_column(column);
        visitor.visit_identifier(&column.name);
        walk_data_type(visitor, &column.data_type);
        if let Some(collation) = &column.collation {
            walk_name(visitor, collation);
        }
        if let Some(path) = &column.path {
            visitor.visit_literal(path);
        }
    }
    if let Some(alias) = &open_json.alias {
        walk_alias(visitor, alias);
    }
}

#[cfg(test)]
mod tests {
    use tsql_model::{
        Batch, BinaryOperator, Expression, GoSeparator, Identifier, Literal, LiteralKind, Name,
        OrderByItem, Script, SelectItem, SelectStatement, Span, Statement, UnaryOperator,
    };

    use super::{walk_script, AstVisitor, EngineError};

    #[derive(Default)]
    struct Counter {
        scripts: usize,
        batches: usize,
        separators: usize,
        statements: usize,
        empty_statements: usize,
        error_statements: usize,
        unknown_statements: usize,
        expressions: usize,
        names: usize,
        identifiers: usize,
        selects: usize,
        items: usize,
        order_by: usize,
        literals: usize,
    }

    impl AstVisitor for Counter {
        fn visit_script(&mut self, _script: &Script) {
            self.scripts += 1;
        }

        fn visit_batch(&mut self, _batch: &Batch) {
            self.batches += 1;
        }

        fn visit_go_separator(&mut self, _separator: &GoSeparator) {
            self.separators += 1;
        }

        fn visit_statement(&mut self, _statement: &tsql_model::Statement) {
            self.statements += 1;
        }

        fn visit_empty_statement(&mut self, _statement: &Statement) {
            self.empty_statements += 1;
        }

        fn visit_error_statement(&mut self, _statement: &Statement) {
            self.error_statements += 1;
        }

        fn visit_unknown_statement(&mut self, _statement: &Statement) {
            self.unknown_statements += 1;
        }

        fn visit_select_statement(&mut self, _statement: &SelectStatement) {
            self.selects += 1;
        }

        fn visit_select_item(&mut self, _item: &SelectItem) {
            self.items += 1;
        }

        fn visit_order_by_item(&mut self, _item: &OrderByItem) {
            self.order_by += 1;
        }

        fn visit_expression(&mut self, _expression: &Expression) {
            self.expressions += 1;
        }

        fn visit_name(&mut self, _name: &Name) {
            self.names += 1;
        }

        fn visit_identifier(&mut self, _identifier: &Identifier) {
            self.identifiers += 1;
        }

        fn visit_literal(&mut self, _literal: &Literal) {
            self.literals += 1;
        }
    }

    struct NoopVisitor;

    impl AstVisitor for NoopVisitor {}

    #[test]
    fn visitor_walks_the_root_before_children() {
        let mut counter = Counter::default();
        walk_script(&mut counter, &Script::empty());
        assert_eq!(counter.scripts, 1);
        assert_eq!(counter.batches, 0);
        assert_eq!(counter.separators, 0);
        assert_eq!(counter.statements, 0);
    }

    #[test]
    fn visitor_walks_expression_children_depth_first() {
        let span = Span::new(0, 1).expect("valid span");
        let expression = Expression::Binary {
            left: Box::new(Expression::Literal(Literal {
                kind: LiteralKind::Number,
                text: "1".to_owned(),
                span,
            })),
            operator: BinaryOperator::Add,
            right: Box::new(Expression::Name(Name {
                parts: vec![Identifier {
                    text: "value".to_owned(),
                    span,
                }],
                span,
            })),
            span,
        };
        let script = Script {
            batches: vec![Batch {
                statements: vec![Statement::Select(SelectStatement {
                    items: vec![SelectItem {
                        assignment: None,
                        expression,
                        alias: None,
                        span,
                    }],
                    with_clause: None,
                    modifier: None,
                    top: None,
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
                })],
                separator: None,
                span,
            }],
            span,
        };
        let mut counter = Counter::default();

        walk_script(&mut counter, &script);
        walk_script(&mut NoopVisitor, &script);

        assert_eq!(counter.statements, 1);
        assert_eq!(counter.expressions, 3);
        assert_eq!(counter.names, 1);
        assert_eq!(counter.identifiers, 1);
        assert_eq!(counter.selects, 1);
        assert_eq!(counter.items, 1);
        assert_eq!(counter.literals, 1);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn visitor_dispatches_every_expression_and_select_surface() {
        let span = Span::empty(4);
        let literal = || {
            Expression::Literal(Literal {
                kind: LiteralKind::Number,
                text: "1".to_owned(),
                span,
            })
        };
        let name = || Name {
            parts: vec![Identifier {
                text: "value".to_owned(),
                span,
            }],
            span,
        };
        let select = SelectStatement {
            items: vec![
                SelectItem {
                    assignment: None,
                    expression: Expression::Unary {
                        operator: UnaryOperator::Minus,
                        operand: Box::new(Expression::Parenthesized {
                            expression: Box::new(literal()),
                            span,
                        }),
                        span,
                    },
                    alias: None,
                    span,
                },
                SelectItem {
                    assignment: None,
                    expression: Expression::Name(name()),
                    alias: None,
                    span,
                },
            ],
            with_clause: None,
            modifier: None,
            top: None,
            into: None,
            from: vec![tsql_model::FromSource::Named {
                name: name(),
                alias: None,
                hints: Vec::new(),
                span,
            }],
            where_clause: Some(Expression::Binary {
                left: Box::new(literal()),
                operator: BinaryOperator::Equal,
                right: Box::new(Expression::Name(name())),
                span,
            }),
            order_by: vec![OrderByItem {
                expression: literal(),
                direction: None,
                span,
            }],
            group_by: Vec::new(),
            having: None,
            offset_fetch: None,
            for_clause: None,
            option: Vec::new(),
            set_operands: Vec::new(),
            span,
        };
        let script = Script {
            batches: vec![Batch {
                statements: vec![
                    Statement::Unknown { span },
                    Statement::Empty { span },
                    Statement::Error {
                        code: "PARSER_ERROR".to_owned(),
                        message: "invalid statement".to_owned(),
                        span,
                    },
                    Statement::Select(select),
                ],
                separator: Some(GoSeparator {
                    repeat_count: Some(2),
                    span,
                }),
                span,
            }],
            span,
        };
        let mut counter = Counter::default();

        walk_script(&mut counter, &script);

        assert_eq!(counter.batches, 1);
        assert_eq!(counter.separators, 1);
        assert_eq!(counter.statements, 4);
        assert_eq!(counter.empty_statements, 1);
        assert_eq!(counter.error_statements, 1);
        assert_eq!(counter.unknown_statements, 1);
        assert_eq!(counter.selects, 1);
        assert_eq!(counter.items, 2);
        assert_eq!(counter.order_by, 1);
        assert_eq!(counter.names, 3);
        assert_eq!(counter.identifiers, 3);
        assert_eq!(counter.literals, 3);
        assert_eq!(counter.expressions, 8);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn visitor_dispatches_rare_public_ast_children() {
        let span = Span::empty(8);
        let identifier = || Identifier {
            text: "item".to_owned(),
            span,
        };
        let name = || Name {
            parts: vec![identifier()],
            span,
        };
        let literal = || {
            Expression::Literal(Literal {
                kind: LiteralKind::Number,
                text: "1".to_owned(),
                span,
            })
        };
        let function = tsql_model::FunctionCall {
            name: name(),
            arguments: vec![literal()],
            all: false,
            distinct: false,
            over: Some(Box::new(tsql_model::WindowSpecification {
                partition_by: vec![literal()],
                order_by: vec![OrderByItem {
                    expression: literal(),
                    direction: None,
                    span,
                }],
                rows: Some(tsql_model::WindowFrame {
                    unit: tsql_model::WindowFrameUnit::Rows,
                    start: tsql_model::WindowFrameBound::Offset {
                        expression: Box::new(literal()),
                        direction: tsql_model::WindowFrameDirection::Preceding,
                        span,
                    },
                    end: Some(tsql_model::WindowFrameBound::Offset {
                        expression: Box::new(literal()),
                        direction: tsql_model::WindowFrameDirection::Following,
                        span,
                    }),
                    span,
                }),
                span,
            })),
            specialized_tokens: Box::new(vec![tsql_model::SpecializedToken {
                kind: tsql_model::SpecializedTokenKind::Word,
                text: "token".to_owned(),
                span,
            }]),
            span,
        };
        let source = tsql_model::FromSource::Join {
            left: Box::new(tsql_model::FromSource::Values {
                rows: vec![tsql_model::InsertValueRow {
                    values: vec![literal()],
                    span,
                }],
                alias: tsql_model::Alias {
                    name: identifier(),
                    explicit: false,
                    span,
                },
                columns: vec![identifier()],
                span,
            }),
            join_type: tsql_model::JoinType::Inner,
            right: Box::new(tsql_model::FromSource::Named {
                name: name(),
                alias: Some(tsql_model::Alias {
                    name: identifier(),
                    explicit: true,
                    span,
                }),
                hints: vec![tsql_model::QueryOption {
                    words: vec![identifier()],
                    arguments: vec![literal()],
                    parenthesized: false,
                    span,
                }],
                span,
            }),
            condition: Some(tsql_model::JoinCondition::Using(vec![name()])),
            span,
        };
        let select = SelectStatement {
            items: vec![
                SelectItem {
                    assignment: Some(identifier()),
                    expression: Expression::Function(function),
                    alias: None,
                    span,
                },
                SelectItem {
                    assignment: None,
                    expression: Expression::Function(tsql_model::FunctionCall {
                        name: name(),
                        arguments: Vec::new(),
                        all: false,
                        distinct: false,
                        over: Some(Box::new(tsql_model::WindowSpecification {
                            partition_by: Vec::new(),
                            order_by: Vec::new(),
                            rows: None,
                            span,
                        })),
                        specialized_tokens: Box::new(Vec::new()),
                        span,
                    }),
                    alias: Some(tsql_model::Alias {
                        name: identifier(),
                        explicit: false,
                        span,
                    }),
                    span,
                },
                SelectItem {
                    assignment: None,
                    expression: Expression::Function(tsql_model::FunctionCall {
                        name: name(),
                        arguments: Vec::new(),
                        all: false,
                        distinct: false,
                        over: Some(Box::new(tsql_model::WindowSpecification {
                            partition_by: Vec::new(),
                            order_by: Vec::new(),
                            rows: Some(tsql_model::WindowFrame {
                                unit: tsql_model::WindowFrameUnit::Range,
                                start: tsql_model::WindowFrameBound::CurrentRow { span },
                                end: Some(tsql_model::WindowFrameBound::CurrentRow { span }),
                                span,
                            }),
                            span,
                        })),
                        specialized_tokens: Box::new(Vec::new()),
                        span,
                    }),
                    alias: None,
                    span,
                },
                SelectItem {
                    assignment: None,
                    expression: Expression::Function(tsql_model::FunctionCall {
                        name: name(),
                        arguments: Vec::new(),
                        all: false,
                        distinct: false,
                        over: Some(Box::new(tsql_model::WindowSpecification {
                            partition_by: Vec::new(),
                            order_by: Vec::new(),
                            rows: Some(tsql_model::WindowFrame {
                                unit: tsql_model::WindowFrameUnit::Rows,
                                start: tsql_model::WindowFrameBound::Unbounded {
                                    direction: tsql_model::WindowFrameDirection::Preceding,
                                    span,
                                },
                                end: None,
                                span,
                            }),
                            span,
                        })),
                        specialized_tokens: Box::new(Vec::new()),
                        span,
                    }),
                    alias: None,
                    span,
                },
                SelectItem {
                    assignment: None,
                    expression: Expression::Function(tsql_model::FunctionCall {
                        name: name(),
                        arguments: Vec::new(),
                        all: false,
                        distinct: false,
                        over: None,
                        specialized_tokens: Box::new(Vec::new()),
                        span,
                    }),
                    alias: None,
                    span,
                },
                SelectItem {
                    assignment: None,
                    expression: Expression::Like {
                        expression: Box::new(literal()),
                        not: true,
                        pattern: Box::new(literal()),
                        escape: None,
                        span,
                    },
                    alias: None,
                    span,
                },
            ],
            with_clause: Some(tsql_model::WithClause {
                ctes: Vec::new(),
                span,
            }),
            modifier: None,
            top: Some(tsql_model::TopClause {
                expression: literal(),
                percent: false,
                with_ties: false,
                approximate: false,
                span,
            }),
            into: Some(name()),
            from: vec![
                source,
                tsql_model::FromSource::Join {
                    left: Box::new(tsql_model::FromSource::Named {
                        name: name(),
                        alias: None,
                        hints: Vec::new(),
                        span,
                    }),
                    join_type: tsql_model::JoinType::Cross,
                    right: Box::new(tsql_model::FromSource::Named {
                        name: name(),
                        alias: None,
                        hints: Vec::new(),
                        span,
                    }),
                    condition: None,
                    span,
                },
                tsql_model::FromSource::Pivot {
                    source: Box::new(tsql_model::FromSource::Named {
                        name: name(),
                        alias: None,
                        hints: Vec::new(),
                        span,
                    }),
                    operator: tsql_model::PivotOperator::Pivot,
                    aggregate: literal(),
                    value: literal(),
                    columns: vec![literal()],
                    alias: None,
                    span,
                },
                tsql_model::FromSource::Function {
                    function: tsql_model::FunctionCall {
                        name: name(),
                        arguments: Vec::new(),
                        all: false,
                        distinct: false,
                        over: None,
                        specialized_tokens: Box::new(Vec::new()),
                        span,
                    },
                    alias: None,
                    schema: Vec::new(),
                    span,
                },
                tsql_model::FromSource::Pivot {
                    source: Box::new(tsql_model::FromSource::Named {
                        name: name(),
                        alias: None,
                        hints: Vec::new(),
                        span,
                    }),
                    operator: tsql_model::PivotOperator::Unpivot,
                    aggregate: literal(),
                    value: literal(),
                    columns: vec![literal()],
                    alias: Some(tsql_model::Alias {
                        name: identifier(),
                        explicit: false,
                        span,
                    }),
                    span,
                },
            ],
            where_clause: Some(Expression::Like {
                expression: Box::new(literal()),
                not: false,
                pattern: Box::new(literal()),
                escape: Some(Box::new(literal())),
                span,
            }),
            group_by: vec![literal()],
            having: Some(literal()),
            order_by: Vec::new(),
            offset_fetch: Some(tsql_model::OffsetFetch {
                offset: literal(),
                fetch: Some(literal()),
                first: true,
                fetch_rows: false,
                span,
            }),
            for_clause: Some(tsql_model::ForClause {
                mode: tsql_model::ForMode::JsonPath,
                options: Vec::new(),
                span,
            }),
            option: Vec::new(),
            set_operands: vec![tsql_model::SetOperand {
                operator: tsql_model::SetOperator::Except,
                query: Box::new(SelectStatement {
                    items: Vec::new(),
                    with_clause: None,
                    modifier: None,
                    top: None,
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
                }),
                span,
            }],
            span,
        };
        walk_script(
            &mut NoopVisitor,
            &Script {
                batches: vec![Batch {
                    statements: vec![Statement::Select(select)],
                    separator: None,
                    span,
                }],
                span,
            },
        );
    }

    #[test]
    fn engine_errors_have_stable_messages() {
        assert_eq!(
            EngineError::Unsupported("generator").to_string(),
            "unsupported: generator"
        );
        assert_eq!(
            EngineError::InvalidInput("bad tokens".to_owned()).to_string(),
            "invalid input: bad tokens"
        );
    }
}
