use std::path::Path;

use tsql_differential::Corpus;
use tsql_model::{
    AssignmentOperator, Batch, CursorOption, CursorStatement, CursorType, DdlOption, Declaration,
    Expression, FromSource, GoSeparator, Identifier, InValues, InsertSource, JoinCondition,
    Literal, LiteralKind, MergeAction, MergeMatchType, Name, OpenJsonSource, SortDirection, Span,
    SpecializedBody, TableConstraintKind, TransactionAction, VectorSearchTable, WaitForKind,
    WindowFrameBound, WindowFrameDirection,
};
use tsql_parser::{BinaryOperator, DdlObject, Script, Statement, TableElement, TsqlParser};

fn assert_rejected(script: &Script, mutation: &str) {
    let parser = TsqlParser::default();
    let dialect = tsql_parser::Dialect::sql_server(tsql_parser::SqlServerVersion::SqlServer2025);
    assert!(
        parser.generate(script, &dialect).is_err(),
        "invalid AST mutation {mutation} was accepted"
    );
}
fn parse(sql: &str) -> Script {
    let parser = TsqlParser::default();
    let source = tsql_parser::Source::new("generator-contract", "mutation.sql", sql);
    parser
        .parse(
            &source,
            &tsql_parser::Dialect::sql_server(tsql_parser::SqlServerVersion::SqlServer2025),
        )
        .expect("fixture parses")
        .script
}

#[test]
#[allow(clippy::too_many_lines)]
fn corpus_ast_mutations_are_rejected_by_the_public_generator() {
    let corpus =
        Corpus::load(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/manifest.json"))
            .expect("committed corpus loads");
    let parser = TsqlParser::default();

    for fixture in corpus.fixtures() {
        let case = fixture
            .to_comparison_case()
            .expect("validated fixture becomes a comparison case");
        let parsed = parser
            .parse(&case.source, &case.dialect)
            .expect("fixture parses");
        if !parsed.diagnostics.is_empty() {
            continue;
        }

        for (batch_index, batch) in parsed.script.batches.iter().enumerate() {
            for (statement_index, statement) in batch.statements.iter().enumerate() {
                let mutate = |tag: &str, change: &dyn Fn(&mut Statement)| {
                    let mut script = parsed.script.clone();
                    change(&mut script.batches[batch_index].statements[statement_index]);
                    assert_rejected(&script, &format!("{}: {tag}", fixture.manifest.case_id));
                };

                match statement {
                    Statement::Select(select) => {
                        if !select.items.is_empty() {
                            mutate("empty SELECT items", &|statement| {
                                let Statement::Select(select) = statement else {
                                    return;
                                };
                                select.items.clear();
                            });
                        }
                        if select.with_clause.is_some() {
                            mutate("empty WITH clause", &|statement| {
                                let Statement::Select(select) = statement else {
                                    return;
                                };
                                select
                                    .with_clause
                                    .as_mut()
                                    .expect("WITH clause exists")
                                    .ctes
                                    .clear();
                            });
                        }
                    }

                    Statement::Insert(insert) => {
                        if insert.output.is_some() {
                            mutate("empty INSERT OUTPUT", &|statement| {
                                let Statement::Insert(insert) = statement else {
                                    return;
                                };
                                insert.output.as_mut().expect("OUTPUT exists").items.clear();
                            });
                        }
                        if matches!(insert.source, InsertSource::Values { .. }) {
                            mutate("empty INSERT VALUES", &|statement| {
                                let Statement::Insert(insert) = statement else {
                                    return;
                                };
                                let InsertSource::Values { rows, .. } = &mut insert.source else {
                                    return;
                                };
                                rows.clear();
                            });
                        }
                    }
                    Statement::Update(update) => {
                        if !update.assignments.is_empty() {
                            mutate("empty UPDATE assignments", &|statement| {
                                let Statement::Update(update) = statement else {
                                    return;
                                };
                                update.assignments.clear();
                            });
                        }
                    }
                    Statement::Delete(delete) => {
                        if delete.output.is_some() {
                            mutate("empty DELETE OUTPUT", &|statement| {
                                let Statement::Delete(delete) = statement else {
                                    return;
                                };
                                delete.output.as_mut().expect("OUTPUT exists").items.clear();
                            });
                        }
                    }
                    Statement::Merge(merge) => {
                        if !merge.when_clauses.is_empty() {
                            mutate("empty MERGE WHEN list", &|statement| {
                                let Statement::Merge(merge) = statement else {
                                    return;
                                };
                                merge.when_clauses.clear();
                            });
                        }
                    }
                    Statement::Declare(declare) => {
                        if !declare.declarations.is_empty() {
                            mutate("empty DECLARE list", &|statement| {
                                let Statement::Declare(declare) = statement else {
                                    return;
                                };
                                declare.declarations.clear();
                            });
                        }
                    }
                    Statement::Throw(throw) => {
                        if throw.error_number.is_some() {
                            mutate("partial THROW", &|statement| {
                                let Statement::Throw(throw) = statement else {
                                    return;
                                };
                                throw.message = None;
                                throw.state = None;
                            });
                        }
                    }
                    Statement::Ddl(ddl) => {
                        if !matches!(ddl.object, DdlObject::Program(_) | DdlObject::Index(_)) {
                            mutate("empty DDL name", &|statement| {
                                let Statement::Ddl(ddl) = statement else {
                                    return;
                                };
                                match &mut ddl.object {
                                    DdlObject::Schema(value) => value.name.parts.clear(),
                                    DdlObject::Table(value) => value.name.parts.clear(),
                                    DdlObject::Index(_) => {}
                                    DdlObject::View(value) => value.name.parts.clear(),
                                    DdlObject::Synonym(value) => value.target = None,
                                    DdlObject::Sequence(value) => value.name.parts.clear(),
                                    DdlObject::Program(value) => value.name.parts.clear(),
                                    DdlObject::Trigger(value) => {
                                        value.server_scope = false;
                                        value.database_scope = false;
                                        value.target = None;
                                    }
                                    DdlObject::Type(value) => value.name.parts.clear(),
                                    DdlObject::Principal(value) => value.name.parts.clear(),
                                }
                            });
                        }
                        if let DdlObject::Table(table) = &ddl.object {
                            if table
                                .elements
                                .iter()
                                .any(|element| matches!(element, TableElement::Column(_)))
                            {
                                mutate("column without type or expression", &|statement| {
                                    let Statement::Ddl(ddl) = statement else {
                                        return;
                                    };
                                    let DdlObject::Table(table) = &mut ddl.object else {
                                        return;
                                    };
                                    let Some(column) = table.elements.iter_mut().find_map(
                                        |element| match element {
                                            TableElement::Column(column) => Some(column),
                                            _ => None,
                                        },
                                    ) else {
                                        return;
                                    };
                                    column.data_type = None;
                                    column.computed = None;
                                });
                            }
                        }
                    }
                    Statement::Specialized(specialized)
                        if matches!(
                            &specialized.body,
                            SpecializedBody::Tokens { tokens, .. } if !tokens.is_empty()
                        ) =>
                    {
                        mutate("empty specialized tokens", &|statement| {
                            let Statement::Specialized(specialized) = statement else {
                                return;
                            };
                            if let SpecializedBody::Tokens { tokens, .. } = &mut specialized.body {
                                tokens.clear();
                            }
                        });
                    }
                    _ => {}
                }
            }
        }
    }
}

#[test]
#[allow(clippy::too_many_lines)]
fn query_source_and_expression_mutations_fail_closed() {
    let mut join =
        parse("SELECT * FROM dbo.left_t JOIN dbo.right_t ON dbo.left_t.id = dbo.right_t.id");
    let Statement::Select(select) = &mut join.batches[0].statements[0] else {
        panic!("expected SELECT");
    };
    let FromSource::Join { condition, .. } = &mut select.from[0] else {
        panic!("expected JOIN");
    };
    *condition = None;
    assert_rejected(&join, "non-CROSS JOIN without condition");

    let mut values = parse("SELECT * FROM (VALUES (1)) v(value)");
    let Statement::Select(select) = &mut values.batches[0].statements[0] else {
        panic!("expected SELECT");
    };
    let FromSource::Values { rows, .. } = &mut select.from[0] else {
        panic!("expected VALUES source");
    };
    rows[0].values.clear();
    assert_rejected(&values, "empty VALUES source row");

    let mut insert_values = parse("INSERT dbo.t(value) VALUES (1)");
    let Statement::Insert(insert) = &mut insert_values.batches[0].statements[0] else {
        panic!("expected INSERT");
    };
    let InsertSource::Values { rows, .. } = &mut insert.source else {
        panic!("expected VALUES insert");
    };
    rows[0].values.clear();
    assert_rejected(&insert_values, "empty INSERT VALUES row");

    let mut case = parse("SELECT CASE WHEN 1 = 1 THEN 2 END");
    let Statement::Select(select) = &mut case.batches[0].statements[0] else {
        panic!("expected SELECT");
    };
    let Expression::Case { branches, .. } = &mut select.items[0].expression else {
        panic!("expected CASE");
    };
    branches.clear();
    assert_rejected(&case, "CASE without WHEN branch");

    let mut join_using = parse("SELECT * FROM dbo.left_t JOIN dbo.right_t USING (id)");
    let Statement::Select(select) = &mut join_using.batches[0].statements[0] else {
        panic!("expected SELECT");
    };
    let FromSource::Join { condition, .. } = &mut select.from[0] else {
        panic!("expected JOIN");
    };
    *condition = Some(JoinCondition::Using(Vec::new()));
    assert_rejected(&join_using, "USING without column");

    let mut in_values = parse("SELECT 1 WHERE 1 IN (1)");
    let Statement::Select(select) = &mut in_values.batches[0].statements[0] else {
        panic!("expected SELECT");
    };
    let Expression::In { values, .. } = select.where_clause.as_mut().expect("WHERE exists") else {
        panic!("expected IN");
    };
    *values = InValues::Expressions(Vec::new());
    assert_rejected(&in_values, "empty IN list");

    let mut alias = parse("SELECT 1 AS value");
    let Statement::Select(select) = &mut alias.batches[0].statements[0] else {
        panic!("expected SELECT");
    };
    select.items[0]
        .alias
        .as_mut()
        .expect("alias exists")
        .name
        .text
        .clear();
    assert_rejected(&alias, "empty alias");

    let mut option = parse("SELECT 1 OPTION (RECOMPILE)");
    let Statement::Select(select) = &mut option.batches[0].statements[0] else {
        panic!("expected SELECT");
    };
    select.option[0].words.clear();
    assert_rejected(&option, "empty query option");

    let mut name = parse("SELECT name FROM dbo.t");
    let Statement::Select(select) = &mut name.batches[0].statements[0] else {
        panic!("expected SELECT");
    };
    select.from[0] = FromSource::Named {
        name: Name {
            parts: Vec::new(),
            span: tsql_model::Span::empty(0),
        },
        alias: None,
        hints: Vec::new(),
        span: tsql_model::Span::empty(0),
    };
    assert_rejected(&name, "empty name");

    let mut insert_top = parse("INSERT TOP (1) dbo.t VALUES (1)");
    let Statement::Insert(insert) = &mut insert_top.batches[0].statements[0] else {
        panic!("expected INSERT");
    };
    insert.top.as_mut().expect("TOP exists").with_ties = true;
    assert_rejected(&insert_top, "INSERT TOP WITH TIES");

    let mut update_top = parse("UPDATE TOP (1) dbo.t SET value = 1");
    let Statement::Update(update) = &mut update_top.batches[0].statements[0] else {
        panic!("expected UPDATE");
    };
    update.top.as_mut().expect("TOP exists").with_ties = true;
    assert_rejected(&update_top, "UPDATE TOP WITH TIES");

    let mut delete_top = parse("DELETE TOP (1) FROM dbo.t");
    let Statement::Delete(delete) = &mut delete_top.batches[0].statements[0] else {
        panic!("expected DELETE");
    };
    delete.top.as_mut().expect("TOP exists").with_ties = true;
    assert_rejected(&delete_top, "DELETE TOP WITH TIES");

    let mut cursor = parse("FETCH ABSOLUTE 1 FROM row_cursor");
    let Statement::Cursor(CursorStatement::Fetch { offset, .. }) =
        &mut cursor.batches[0].statements[0]
    else {
        panic!("expected FETCH");
    };
    *offset = None;
    assert_rejected(&cursor, "FETCH ABSOLUTE without offset");

    let mut declaration = parse("DECLARE @value int");
    let Statement::Declare(declare) = &mut declaration.batches[0].statements[0] else {
        panic!("expected DECLARE");
    };
    let Declaration::Variable { data_type, .. } = &mut declare.declarations[0] else {
        panic!("expected variable");
    };
    *data_type = None;
    assert_rejected(&declaration, "variable without data type");

    let mut merge = parse(
        "MERGE dbo.t USING dbo.s ON dbo.t.id = dbo.s.id WHEN MATCHED THEN UPDATE SET value = 1;",
    );
    let Statement::Merge(statement) = &mut merge.batches[0].statements[0] else {
        panic!("expected MERGE");
    };
    let MergeAction::Update { assignments, .. } = &mut statement.when_clauses[0].action else {
        panic!("expected MERGE UPDATE");
    };
    assignments.clear();
    assert_rejected(&merge, "MERGE UPDATE without assignments");

    let mut merge_match = parse("MERGE dbo.t USING dbo.s ON dbo.t.id = dbo.s.id WHEN NOT MATCHED BY TARGET THEN INSERT(value) VALUES (1);");
    let Statement::Merge(statement) = &mut merge_match.batches[0].statements[0] else {
        panic!("expected MERGE");
    };
    statement.when_clauses[0].match_type = MergeMatchType::Matched;
    assert_rejected(&merge_match, "MERGE INSERT with wrong match type");

    let mut cursor_declaration = parse("DECLARE c CURSOR FOR SELECT 1");
    let Statement::Declare(declare) = &mut cursor_declaration.batches[0].statements[0] else {
        panic!("expected DECLARE");
    };
    let Declaration::Cursor { query, .. } = &mut declare.declarations[0] else {
        panic!("expected cursor declaration");
    };
    *query = None;
    assert_rejected(
        &cursor_declaration,
        "cursor declaration without SELECT query",
    );
}

#[test]
#[allow(clippy::too_many_lines)]
fn corpus_boolean_ast_variants_generate_canonically() {
    let corpus =
        Corpus::load(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/manifest.json"))
            .expect("committed corpus loads");
    let parser = TsqlParser::default();
    let dialect = tsql_parser::Dialect::sql_server(tsql_parser::SqlServerVersion::SqlServer2025);
    let mut variants = 0;

    for fixture in corpus.fixtures() {
        let case = fixture
            .to_comparison_case()
            .expect("validated fixture becomes a comparison case");
        let parsed = parser
            .parse(&case.source, &case.dialect)
            .expect("fixture parses");
        if !parsed.diagnostics.is_empty() {
            continue;
        }
        for (batch_index, batch) in parsed.script.batches.iter().enumerate() {
            for (statement_index, statement) in batch.statements.iter().enumerate() {
                let mut variants_for_statement = Vec::new();
                match statement {
                    Statement::Select(select) => {
                        if select.top.as_ref().is_some_and(|top| !top.approximate) {
                            let mut script = parsed.script.clone();
                            let Statement::Select(select) =
                                &mut script.batches[batch_index].statements[statement_index]
                            else {
                                unreachable!("statement identity is stable");
                            };
                            let top = select.top.as_mut().expect("TOP exists");
                            top.percent = !top.percent;
                            top.with_ties = true;
                            variants_for_statement.push(script);
                        }
                        if !select.items.is_empty() {
                            let mut script = parsed.script.clone();
                            let Statement::Select(select) =
                                &mut script.batches[batch_index].statements[statement_index]
                            else {
                                unreachable!("statement identity is stable");
                            };
                            for item in &mut select.items {
                                if let Some(alias) = &mut item.alias {
                                    alias.explicit = !alias.explicit;
                                }
                            }
                            variants_for_statement.push(script);
                        }
                        if !select.order_by.is_empty() {
                            let mut script = parsed.script.clone();
                            let Statement::Select(select) =
                                &mut script.batches[batch_index].statements[statement_index]
                            else {
                                unreachable!("statement identity is stable");
                            };
                            for item in &mut select.order_by {
                                item.direction = Some(match item.direction {
                                    Some(SortDirection::Descending) => SortDirection::Ascending,
                                    _ => SortDirection::Descending,
                                });
                            }
                            variants_for_statement.push(script);
                        }
                        if select
                            .offset_fetch
                            .as_ref()
                            .and_then(|value| value.fetch.as_ref())
                            .is_some()
                        {
                            let mut script = parsed.script.clone();
                            let Statement::Select(select) =
                                &mut script.batches[batch_index].statements[statement_index]
                            else {
                                unreachable!("statement identity is stable");
                            };
                            let offset = select.offset_fetch.as_mut().expect("offset exists");
                            offset.first = !offset.first;
                            offset.fetch_rows = !offset.fetch_rows;
                            variants_for_statement.push(script);
                        }
                    }
                    Statement::Insert(insert) => {
                        if insert.top.is_some() {
                            let mut script = parsed.script.clone();
                            let Statement::Insert(insert) =
                                &mut script.batches[batch_index].statements[statement_index]
                            else {
                                unreachable!("statement identity is stable");
                            };
                            insert.top.as_mut().expect("TOP exists").percent = true;
                            variants_for_statement.push(script);
                        }
                    }
                    Statement::Update(update) => {
                        if update.top.is_some() {
                            let mut script = parsed.script.clone();
                            let Statement::Update(update) =
                                &mut script.batches[batch_index].statements[statement_index]
                            else {
                                unreachable!("statement identity is stable");
                            };
                            update.top.as_mut().expect("TOP exists").percent = true;
                            variants_for_statement.push(script);
                        }
                    }
                    Statement::Delete(delete) => {
                        if delete.top.is_some() {
                            let mut script = parsed.script.clone();
                            let Statement::Delete(delete) =
                                &mut script.batches[batch_index].statements[statement_index]
                            else {
                                unreachable!("statement identity is stable");
                            };
                            delete.top.as_mut().expect("TOP exists").percent = true;
                            variants_for_statement.push(script);
                        }
                    }
                    Statement::Merge(merge) => {
                        if merge.top.is_some() {
                            let mut script = parsed.script.clone();
                            let Statement::Merge(merge) =
                                &mut script.batches[batch_index].statements[statement_index]
                            else {
                                unreachable!("statement identity is stable");
                            };
                            merge.top.as_mut().expect("TOP exists").percent = true;
                            variants_for_statement.push(script);
                        }
                    }
                    Statement::Declare(_) => {
                        let mut script = parsed.script.clone();
                        let Statement::Declare(declare) =
                            &mut script.batches[batch_index].statements[statement_index]
                        else {
                            unreachable!("statement identity is stable");
                        };
                        for declaration in &mut declare.declarations {
                            if let Declaration::Cursor {
                                cursor_type,
                                options,
                                ..
                            } = declaration
                            {
                                *cursor_type = Some(CursorType::Global);
                                options.extend([
                                    CursorOption::ForwardOnly,
                                    CursorOption::Scroll,
                                    CursorOption::TypeWarning,
                                ]);
                            } else if let Declaration::Variable { cursor, .. } = declaration {
                                *cursor = true;
                            }
                        }
                        variants_for_statement.push(script);
                    }
                    Statement::Set(_set) => {
                        let mut script = parsed.script.clone();
                        let Statement::Set(set) =
                            &mut script.batches[batch_index].statements[statement_index]
                        else {
                            unreachable!("statement identity is stable");
                        };
                        set.operator = AssignmentOperator::BitwiseXor;
                        variants_for_statement.push(script);
                    }
                    Statement::Raiserror(_raise) => {
                        let mut script = parsed.script.clone();
                        let Statement::Raiserror(raise) =
                            &mut script.batches[batch_index].statements[statement_index]
                        else {
                            unreachable!("statement identity is stable");
                        };
                        raise.options.clear();
                        variants_for_statement.push(script);
                    }
                    Statement::Transaction(_transaction) => {
                        let mut script = parsed.script.clone();
                        let Statement::Transaction(transaction) =
                            &mut script.batches[batch_index].statements[statement_index]
                        else {
                            unreachable!("statement identity is stable");
                        };
                        transaction.action = match transaction.action {
                            TransactionAction::Begin => TransactionAction::Commit,
                            _ => TransactionAction::Begin,
                        };
                        transaction.distributed = false;
                        transaction.mark = None;
                        transaction.delayed_durability = None;
                        transaction.name = transaction.name.take().or_else(|| {
                            Some(Identifier {
                                text: "work".to_owned(),
                                span: transaction.span,
                            })
                        });
                        variants_for_statement.push(script);
                    }
                    Statement::WaitFor(_wait) => {
                        let mut script = parsed.script.clone();
                        let Statement::WaitFor(wait) =
                            &mut script.batches[batch_index].statements[statement_index]
                        else {
                            unreachable!("statement identity is stable");
                        };
                        wait.kind = match wait.kind {
                            WaitForKind::Delay => WaitForKind::Time,
                            WaitForKind::Time => WaitForKind::Delay,
                        };
                        variants_for_statement.push(script);
                    }
                    Statement::Permission(_permission) => {
                        let mut script = parsed.script.clone();
                        let Statement::Permission(permission) =
                            &mut script.batches[batch_index].statements[statement_index]
                        else {
                            unreachable!("statement identity is stable");
                        };
                        permission.grant_option = !permission.grant_option;
                        permission.cascade = !permission.cascade;
                        if let Some(target) = &mut permission.target {
                            target.class = target.class.take().or_else(|| {
                                Some(Identifier {
                                    text: "OBJECT".to_owned(),
                                    span: target.span,
                                })
                            });
                        }
                        variants_for_statement.push(script);
                    }
                    // ALTER INDEX operations render only their exact typed shape, so
                    // flipping unique/clustered or appending options makes an invalid AST.
                    Statement::Ddl(ddl)
                        if matches!(
                            &ddl.object,
                            DdlObject::Index(index)
                                if index.operation.is_some()
                        ) => {}
                    Statement::Ddl(_ddl) => {
                        let mut script = parsed.script.clone();
                        let Statement::Ddl(ddl) =
                            &mut script.batches[batch_index].statements[statement_index]
                        else {
                            unreachable!("statement identity is stable");
                        };
                        ddl.if_exists = !ddl.if_exists;
                        match &mut ddl.object {
                            DdlObject::Index(index) => {
                                index.unique = !index.unique;
                                index.clustered = Some(!index.clustered.unwrap_or(false));
                            }
                            DdlObject::Table(table) => {
                                for element in &mut table.elements {
                                    let tsql_model::TableElement::Column(column) = element else {
                                        continue;
                                    };
                                    if let Some(identity) = &mut column.identity {
                                        identity.seed = None;
                                    }
                                }
                                for option in &mut table.options {
                                    option.preceded_by_comma = !option.preceded_by_comma;
                                }
                                for element in &mut table.elements {
                                    if let tsql_model::TableElement::Constraint(constraint) =
                                        element
                                    {
                                        if let TableConstraintKind::PrimaryKey {
                                            clustered, ..
                                        }
                                        | TableConstraintKind::Unique { clustered, .. } =
                                            &mut constraint.kind
                                        {
                                            *clustered = Some(!clustered.unwrap_or(false));
                                        }
                                    }
                                }
                            }
                            DdlObject::Program(program) => {
                                for parameter in &mut program.parameters {
                                    parameter.output = !parameter.output;
                                    parameter.readonly = !parameter.readonly;
                                }
                            }
                            DdlObject::Trigger(trigger) => {
                                trigger.server_scope = false;
                                trigger.database_scope = !trigger.database_scope;
                            }
                            _ => {}
                        }
                        match &mut ddl.object {
                            DdlObject::Index(value) => append_enabled_options(&mut value.options),
                            DdlObject::View(value) => append_enabled_options(&mut value.options),
                            DdlObject::Sequence(value) => {
                                append_enabled_options(&mut value.options);
                            }
                            DdlObject::Program(value) => append_enabled_options(&mut value.options),
                            DdlObject::Trigger(value) => append_enabled_options(&mut value.options),
                            DdlObject::Type(value) => append_enabled_options(&mut value.options),
                            DdlObject::Principal(value) => {
                                append_enabled_options(&mut value.options);
                            }
                            DdlObject::Table(value) => append_enabled_options(&mut value.options),
                            DdlObject::Schema(_) | DdlObject::Synonym(_) => {}
                        }
                        variants_for_statement.push(script);
                    }
                    Statement::Cursor(CursorStatement::Fetch { .. }) => {
                        let mut script = parsed.script.clone();
                        let Statement::Cursor(CursorStatement::Fetch { global, .. }) =
                            &mut script.batches[batch_index].statements[statement_index]
                        else {
                            unreachable!("statement identity is stable");
                        };
                        *global = !*global;
                        variants_for_statement.push(script);
                    }
                    Statement::Cursor(CursorStatement::Action { .. }) => {
                        let mut script = parsed.script.clone();
                        let Statement::Cursor(CursorStatement::Action { global, .. }) =
                            &mut script.batches[batch_index].statements[statement_index]
                        else {
                            unreachable!("statement identity is stable");
                        };
                        *global = !*global;
                        variants_for_statement.push(script);
                    }
                    _ => {}
                }

                for script in variants_for_statement {
                    parser
                        .generate(&script, &dialect)
                        .expect("boolean AST variant remains renderable");
                    variants += 1;
                }
            }
        }
    }
    assert!(variants > 20);
}

fn append_enabled_options(options: &mut Vec<DdlOption>) {
    let span = Span::empty(0);
    options.extend([
        DdlOption {
            words: vec![Identifier {
                text: "OPTION".to_owned(),
                span,
            }],
            value: None,
            enabled: Some(true),
            preceded_by_comma: false,
            parenthesized: false,
            nested: vec![DdlOption {
                words: vec![Identifier {
                    text: "NESTED".to_owned(),
                    span,
                }],
                value: None,
                enabled: Some(false),
                preceded_by_comma: false,
                parenthesized: false,
                nested: Vec::new(),
                span,
            }],
            span,
        },
        DdlOption {
            words: vec![Identifier {
                text: "OPTION".to_owned(),
                span,
            }],
            value: None,
            enabled: Some(false),
            preceded_by_comma: true,
            parenthesized: false,
            nested: Vec::new(),
            span,
        },
        DdlOption {
            words: vec![Identifier {
                text: "CYCLE".to_owned(),
                span,
            }],
            value: None,
            enabled: Some(true),
            preceded_by_comma: true,
            parenthesized: false,
            nested: Vec::new(),
            span,
        },
        DdlOption {
            words: vec![Identifier {
                text: "NO OPTION".to_owned(),
                span,
            }],
            value: None,
            enabled: Some(false),
            preceded_by_comma: true,
            parenthesized: false,
            nested: Vec::new(),
            span,
        },
    ]);
}

#[test]
#[allow(clippy::too_many_lines)]
fn expression_boolean_variants_generate_all_supported_forms() {
    let dialect = tsql_parser::Dialect::sql_server(tsql_parser::SqlServerVersion::SqlServer2025);
    let parser = TsqlParser::default();
    for (sql, mutate) in [
        (
            "SELECT CASE 1 WHEN 1 THEN 2 ELSE 3 END",
            &(|expression: &mut Expression| {
                let Expression::Case {
                    operand,
                    branches,
                    else_result,
                    ..
                } = expression
                else {
                    panic!("expected CASE");
                };
                let literal = branches[0].condition.clone();
                branches[0].condition = Expression::Binary {
                    left: Box::new(literal.clone()),
                    operator: BinaryOperator::Equal,
                    right: Box::new(literal),
                    span: branches[0].condition.span(),
                };
                *operand = None;
                *else_result = None;
            }) as &dyn Fn(&mut Expression),
        ),
        (
            "SELECT TRY_CONVERT(decimal(10, 2), value, 1)",
            &(|expression: &mut Expression| {
                let Expression::Cast(cast) = expression else {
                    panic!("expected CAST");
                };
                cast.try_cast = false;
                cast.convert = true;
                cast.style = None;
            }),
        ),
        (
            "SELECT CASE WHEN 1 IS NOT NULL THEN 1 END, CASE WHEN 1 IN (1) THEN 1 END, CASE WHEN 1 BETWEEN 0 AND 2 THEN 1 END, CASE WHEN 1 LIKE 'x%' ESCAPE '!' THEN 1 END",
            &(|expression: &mut Expression| {
                let Expression::Case { branches, .. } = expression else {
                    panic!("expected CASE");
                };
                let predicate = &mut branches[0].condition;
                match predicate {
                    Expression::Is { not, .. }
                    | Expression::In { not, .. }
                    | Expression::Between { not, .. }
                    | Expression::Like { not, .. } => *not = !*not,
                    _ => panic!("expected predicate"),
                }
                if let Expression::Like { escape, .. } = predicate {
                    *escape = None;
                }
            }),
        ),
        (
            "SELECT CASE WHEN NOT EXISTS (SELECT 1) THEN 1 END",
            &(|expression: &mut Expression| {
                let Expression::Case { branches, .. } = expression else {
                    panic!("expected CASE");
                };
                let expression = if let Expression::Unary { operand, .. } =
                    &mut branches[0].condition
                {
                    operand.as_mut()
                } else {
                    &mut branches[0].condition
                };
                let Expression::Exists { not, .. } = expression else {
                    panic!("expected EXISTS");
                };
                *not = !*not;
            }),
        ),
        (
            "SELECT f(DISTINCT 1)",
            &(|expression: &mut Expression| {
                let Expression::Function(function) = expression else {
                    panic!("expected function");
                };
                function.distinct = false;
                function.all = true;
            }),
        ),
        (
            "SELECT SUM(value) OVER (ORDER BY id ROWS 2 PRECEDING)",
            &(|expression: &mut Expression| {
                let Expression::Function(function) = expression else {
                    panic!("expected function");
                };
                let frame = function
                    .over
                    .as_mut()
                    .expect("window exists")
                    .rows
                    .as_mut()
                    .expect("frame exists");
                let span = frame.span;
                frame.start = WindowFrameBound::Offset {
                    expression: Box::new(Expression::Literal(Literal {
                        kind: LiteralKind::Number,
                        text: "3".to_owned(),
                        span,
                    })),
                    direction: WindowFrameDirection::Following,
                    span,
                };
                frame.end = Some(WindowFrameBound::CurrentRow { span });
            }),
        ),
    ] {
        let mut script = parse(sql);
        let Statement::Select(select) = &mut script.batches[0].statements[0] else {
            panic!("expected SELECT");
        };
        for item in &mut select.items {
            mutate(&mut item.expression);
        }
        parser
            .generate(&script, &dialect)
            .expect("expression boolean variant generates");
    }
}

#[test]
#[allow(clippy::too_many_lines)]
fn generator_optional_ast_forms_remain_renderable() {
    let dialect = tsql_parser::Dialect::sql_server(tsql_parser::SqlServerVersion::SqlServer2025);
    let parser = TsqlParser::default();
    let mut outputs = Vec::new();

    let mut select =
        parse("SELECT TOP (2) PERCENT WITH TIES value AS v FROM dbo.t ORDER BY value ASC");
    outputs.push(
        parser
            .generate(&select, &dialect)
            .expect("original TOP options render"),
    );
    let Statement::Select(select_statement) = &mut select.batches[0].statements[0] else {
        panic!("expected SELECT");
    };
    let top = select_statement.top.as_mut().expect("TOP exists");
    top.percent = false;
    top.with_ties = false;
    select_statement.items[0].assignment = Some(Identifier {
        text: "@target".to_owned(),
        span: select_statement.items[0].span,
    });
    if let Some(alias) = &mut select_statement.items[0].alias {
        alias.explicit = false;
    }
    for item in &mut select_statement.order_by {
        item.direction = None;
    }
    outputs.push(
        parser
            .generate(&select, &dialect)
            .expect("TOP and ordering options render"),
    );

    let mut offset_script = parse("SELECT id FROM dbo.t ORDER BY id OFFSET 1 ROW");
    outputs.push(
        parser
            .generate(&offset_script, &dialect)
            .expect("original OFFSET renders"),
    );
    let Statement::Select(select_statement) = &mut offset_script.batches[0].statements[0] else {
        panic!("expected SELECT");
    };
    let offset = select_statement
        .offset_fetch
        .as_mut()
        .expect("OFFSET exists");
    offset.fetch = Some(Expression::Literal(Literal {
        kind: LiteralKind::Number,
        text: "2".to_owned(),
        span: offset.span,
    }));
    offset.first = true;
    offset.fetch_rows = false;
    outputs.push(
        parser
            .generate(
                &parse("SELECT id FROM dbo.t ORDER BY id OFFSET 1 ROW FETCH FIRST 2 ROW ONLY"),
                &dialect,
            )
            .expect("FETCH FIRST ROW renders"),
    );
    outputs.push(
        parser
            .generate(&offset_script, &dialect)
            .expect("OFFSET variant renders"),
    );

    let mut identity = parse("CREATE TABLE dbo.t(id int IDENTITY(1, 2))");
    let Statement::Ddl(ddl) = &mut identity.batches[0].statements[0] else {
        panic!("expected DDL");
    };
    let DdlObject::Table(table) = &mut ddl.object else {
        panic!("expected table");
    };
    let tsql_model::TableElement::Column(column) = &mut table.elements[0] else {
        panic!("expected column");
    };
    column.identity.as_mut().expect("IDENTITY exists").increment = None;
    outputs.push(
        parser
            .generate(&identity, &dialect)
            .expect("seed-only IDENTITY renders"),
    );

    let mut identity_increment = parse("CREATE TABLE dbo.t(id int IDENTITY(1, 2))");
    let Statement::Ddl(ddl) = &mut identity_increment.batches[0].statements[0] else {
        panic!("expected DDL");
    };
    let DdlObject::Table(table) = &mut ddl.object else {
        panic!("expected table");
    };
    let tsql_model::TableElement::Column(column) = &mut table.elements[0] else {
        panic!("expected column");
    };
    column.identity.as_mut().expect("IDENTITY exists").seed = None;
    outputs.push(
        parser
            .generate(&identity_increment, &dialect)
            .expect("increment-only IDENTITY renders"),
    );

    let mut foreign_key =
        parse("CREATE TABLE dbo.child(parent_id int, CONSTRAINT fk FOREIGN KEY(parent_id) REFERENCES dbo.parent(id))");
    let Statement::Ddl(ddl) = &mut foreign_key.batches[0].statements[0] else {
        panic!("expected DDL");
    };
    let DdlObject::Table(table) = &mut ddl.object else {
        panic!("expected table");
    };
    let tsql_model::TableElement::Constraint(constraint) = &mut table.elements[1] else {
        panic!("expected constraint");
    };
    let TableConstraintKind::ForeignKey {
        referenced_columns, ..
    } = &mut constraint.kind
    else {
        panic!("expected foreign key");
    };
    referenced_columns.clear();
    outputs.push(
        parser
            .generate(&foreign_key, &dialect)
            .expect("unqualified reference renders"),
    );

    let mut view = parse("CREATE VIEW dbo.v AS SELECT 1");
    let Statement::Ddl(ddl) = &mut view.batches[0].statements[0] else {
        panic!("expected DDL");
    };
    let DdlObject::View(definition) = &mut ddl.object else {
        panic!("expected view");
    };
    definition.query = None;
    outputs.push(
        parser
            .generate(&view, &dialect)
            .expect("deferred view definition renders"),
    );

    let mut index = parse("CREATE INDEX ix_t ON dbo.t(id)");
    let Statement::Ddl(ddl) = &mut index.batches[0].statements[0] else {
        panic!("expected DDL");
    };
    let DdlObject::Index(definition) = &mut ddl.object else {
        panic!("expected index");
    };
    definition.table = None;
    outputs.push(
        parser
            .generate(&index, &dialect)
            .expect("index without table renders"),
    );

    let mut permission = parse("GRANT SELECT ON dbo.t TO dbo.user");
    let Statement::Permission(statement) = &mut permission.batches[0].statements[0] else {
        panic!("expected permission");
    };
    statement.target = None;
    statement.grant_option = true;
    statement.cascade = true;
    outputs.push(
        parser
            .generate(&permission, &dialect)
            .expect("permission option variants render"),
    );

    assert!(outputs.iter().all(|output| !output.is_empty()));
}

#[test]
#[allow(clippy::too_many_lines)]
fn generator_collection_error_and_terminator_branches_are_explicit() {
    let dialect = tsql_parser::Dialect::sql_server(tsql_parser::SqlServerVersion::SqlServer2025);
    let parser = TsqlParser::default();
    let span = Span::empty(0);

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
    assert_rejected(&invalid_go, "GO repeat zero");

    let valid_go = Script {
        batches: vec![
            Batch {
                statements: Vec::new(),
                separator: Some(GoSeparator {
                    repeat_count: Some(2),
                    span,
                }),
                span,
            },
            parse("SELECT 1").batches.remove(0),
            Batch {
                statements: vec![Statement::Empty { span }],
                separator: Some(GoSeparator {
                    repeat_count: None,
                    span,
                }),
                span,
            },
        ],
        span,
    };
    assert_eq!(
        parser
            .generate(&valid_go, &dialect)
            .expect("mixed empty and nonempty batches render"),
        "GO 2\nSELECT 1\n;\nGO"
    );

    let mut alterations = parse("ALTER TABLE dbo.t ADD added int");
    let mut second = parse("ALTER TABLE dbo.t DROP COLUMN old_value");
    let Statement::Ddl(first_ddl) = &mut alterations.batches[0].statements[0] else {
        panic!("expected DDL");
    };
    let DdlObject::Table(first_table) = &mut first_ddl.object else {
        panic!("expected table");
    };
    let Statement::Ddl(second_ddl) = &mut second.batches[0].statements[0] else {
        panic!("expected DDL");
    };
    let DdlObject::Table(second_table) = &mut second_ddl.object else {
        panic!("expected table");
    };
    first_table.operations.push(
        second_table
            .operations
            .pop()
            .expect("second table operation"),
    );
    parser
        .generate(&alterations, &dialect)
        .expect("multiple ALTER operations render");

    let mut no_identity_args = parse("CREATE TABLE dbo.t(id int IDENTITY(1, 2))");
    let Statement::Ddl(ddl) = &mut no_identity_args.batches[0].statements[0] else {
        panic!("expected DDL");
    };
    let DdlObject::Table(table) = &mut ddl.object else {
        panic!("expected table");
    };
    let tsql_model::TableElement::Column(column) = &mut table.elements[0] else {
        panic!("expected column");
    };
    let identity = column.identity.as_mut().expect("IDENTITY exists");
    identity.seed = None;
    identity.increment = None;
    parser
        .generate(&no_identity_args, &dialect)
        .expect("argument-free IDENTITY renders");

    let mut check = parse("ALTER TABLE dbo.t WITH NOCHECK CHECK CONSTRAINT ck_t");
    let Statement::Ddl(ddl) = &mut check.batches[0].statements[0] else {
        panic!("expected DDL");
    };
    let DdlObject::Table(table) = &mut ddl.object else {
        panic!("expected table");
    };
    let tsql_model::TableOperation::WithCheck { constraint, .. } = &mut table.operations[0] else {
        panic!("expected WITH CHECK");
    };
    *constraint = None;
    parser
        .generate(&check, &dialect)
        .expect("table-wide WITH NOCHECK renders");

    let mut merge_ties =
        parse("MERGE dbo.t USING dbo.s ON dbo.t.id = dbo.s.id WHEN MATCHED THEN DELETE");
    let Statement::Merge(merge) = &mut merge_ties.batches[0].statements[0] else {
        panic!("expected MERGE");
    };
    merge.top = Some(tsql_model::TopClause {
        expression: Expression::Literal(Literal {
            kind: LiteralKind::Number,
            text: "1".to_owned(),
            span,
        }),
        percent: true,
        with_ties: true,
        approximate: false,
        span,
    });
    assert_rejected(&merge_ties, "MERGE TOP WITH TIES");

    let mut values = parse("SELECT * FROM (VALUES (1)) v(value)");
    let Statement::Select(select) = &mut values.batches[0].statements[0] else {
        panic!("expected SELECT");
    };
    let FromSource::Values { rows, columns, .. } = &mut select.from[0] else {
        panic!("expected VALUES source");
    };
    rows.clear();
    columns.clear();
    assert_rejected(&values, "empty VALUES source rows");

    let mut query_options = parse("SELECT 1 OPTION (HASH JOIN)");
    let Statement::Select(select) = &mut query_options.batches[0].statements[0] else {
        panic!("expected SELECT");
    };
    select.option[0]
        .arguments
        .push(Expression::Literal(Literal {
            kind: LiteralKind::Number,
            text: "1".to_owned(),
            span,
        }));
    select.option[0]
        .arguments
        .push(Expression::Literal(Literal {
            kind: LiteralKind::Number,
            text: "2".to_owned(),
            span,
        }));
    select.option[0].parenthesized = true;
    parser
        .generate(&query_options, &dialect)
        .expect("multi-region query option renders");

    let using = parse("SELECT * FROM dbo.left_t JOIN dbo.right_t USING (id, code)");
    parser
        .generate(&using, &dialect)
        .expect("multi-column JOIN USING renders");

    let mut multi_merge = parse(
        "MERGE dbo.t USING dbo.s ON dbo.t.id = dbo.s.id WHEN NOT MATCHED BY TARGET THEN INSERT(id, value) VALUES (1, 2)",
    );
    let Statement::Merge(merge) = &mut multi_merge.batches[0].statements[0] else {
        panic!("expected MERGE");
    };
    let MergeAction::Insert { columns, .. } = &mut merge.when_clauses[0].action else {
        panic!("expected MERGE INSERT");
    };
    columns.clear();
    parser
        .generate(&multi_merge, &dialect)
        .expect("columnless MERGE INSERT renders");

    let Statement::Merge(merge) = &mut multi_merge.batches[0].statements[0] else {
        panic!("expected MERGE");
    };
    let MergeAction::Insert { values, .. } = &mut merge.when_clauses[0].action else {
        panic!("expected MERGE INSERT");
    };
    values.clear();
    assert_rejected(&multi_merge, "MERGE INSERT without values");

    let multi_sources = parse("SELECT * FROM dbo.a, dbo.b ORDER BY dbo.a.id, dbo.b.id");
    parser
        .generate(&multi_sources, &dialect)
        .expect("multiple source and tail collections render");

    let two_rows = parse("SELECT * FROM (VALUES (1, 2), (3, 4)) v(a, b)");
    parser
        .generate(&two_rows, &dialect)
        .expect("multi-row and multi-column VALUES source renders");

    let mut open_cursor = parse("OPEN row_cursor");
    let Statement::Cursor(CursorStatement::Action { name, .. }) =
        &mut open_cursor.batches[0].statements[0]
    else {
        panic!("expected cursor action");
    };
    name.text.clear();
    let rendered = parser
        .generate(&open_cursor, &dialect)
        .expect("empty cursor name reaches canonical trimming");
    assert_eq!(rendered, "OPEN");

    for sql in [
        "INSERT TOP (1) PERCENT dbo.t VALUES (1)",
        "INSERT TOP (1) dbo.t(a, b) VALUES (1, 2)",
        "INSERT dbo.t VALUES (1)",
    ] {
        parser
            .generate(&parse(sql), &dialect)
            .expect("INSERT TOP and column-list variants render");
    }
}

#[test]
fn nested_expression_name_errors_propagate_from_every_position() {
    let corpus =
        Corpus::load(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/manifest.json"))
            .expect("committed corpus loads");
    let parser = TsqlParser::default();
    let dialect = tsql_parser::Dialect::sql_server(tsql_parser::SqlServerVersion::SqlServer2025);
    let mut mutations = 0;

    for fixture in corpus.fixtures() {
        let case = fixture
            .to_comparison_case()
            .expect("validated fixture becomes a comparison case");
        let parsed = parser
            .parse(&case.source, &case.dialect)
            .expect("query parses");
        if !parsed.diagnostics.is_empty() {
            continue;
        }
        let name_count = parsed
            .script
            .batches
            .iter()
            .flat_map(|batch| &batch.statements)
            .map(count_statement_names)
            .sum::<usize>();

        for target in 0..name_count {
            let mut mutated = parsed.script.clone();
            let mut remaining = target;
            let found = mutated
                .batches
                .iter_mut()
                .flat_map(|batch| &mut batch.statements)
                .any(|statement| invalidate_statement_name(statement, &mut remaining));
            assert!(found, "{} target {target} was not found", case.id);
            assert_rejected(&mutated, &format!("{} expression-name {target}", case.id));
            mutations += 1;
        }
    }
    assert!(
        mutations > 100,
        "only {mutations} nested expression mutations ran"
    );
    let _ = dialect;
}

#[allow(clippy::too_many_lines)]
fn count_expression_names(expression: &Expression) -> usize {
    match expression {
        Expression::Name(_)
        | Expression::Wildcard {
            qualifier: Some(_), ..
        } => 1,
        Expression::Wildcard {
            qualifier: None, ..
        }
        | Expression::Variable { .. }
        | Expression::Literal(_)
        | Expression::Match { .. } => 0,
        Expression::Unary { operand, .. } => count_expression_names(operand),
        Expression::Parenthesized { expression, .. } => count_expression_names(expression),
        Expression::Binary { left, right, .. } | Expression::IsDistinctFrom { left, right, .. } => {
            count_expression_names(left) + count_expression_names(right)
        }
        Expression::Function(function) => {
            count_name(&function.name)
                + function
                    .arguments
                    .iter()
                    .map(count_expression_names)
                    .sum::<usize>()
                + function
                    .over
                    .iter()
                    .flat_map(|window| &window.partition_by)
                    .map(count_expression_names)
                    .sum::<usize>()
                + function
                    .over
                    .iter()
                    .flat_map(|window| &window.order_by)
                    .map(|item| count_expression_names(&item.expression))
                    .sum::<usize>()
        }
        Expression::JsonConstructor(constructor) => match &constructor.values {
            tsql_parser::JsonConstructorValues::Array(values) => {
                values.iter().map(count_expression_names).sum()
            }
            tsql_parser::JsonConstructorValues::Object(pairs) => pairs
                .iter()
                .map(|(key, value)| count_expression_names(key) + count_expression_names(value))
                .sum(),
        },
        Expression::FullTextPredicate(predicate) => {
            let target_count = match &predicate.target {
                tsql_parser::FullTextTarget::Column(column) => count_name(column),
                tsql_parser::FullTextTarget::Columns(columns) => {
                    columns.iter().map(count_name).sum()
                }
                tsql_parser::FullTextTarget::Wildcard(qualifier) => {
                    qualifier.as_ref().map_or(0, count_name)
                }
                tsql_parser::FullTextTarget::Property { column, property } => {
                    count_name(column) + count_expression_names(property)
                }
            };
            target_count
                + count_expression_names(&predicate.search)
                + predicate
                    .language
                    .as_deref()
                    .map_or(0, count_expression_names)
        }
        Expression::Case {
            operand,
            branches,
            else_result,
            ..
        } => {
            operand.as_deref().map_or(0, count_expression_names)
                + branches
                    .iter()
                    .map(|branch| {
                        count_expression_names(&branch.condition)
                            + count_expression_names(&branch.result)
                    })
                    .sum::<usize>()
                + else_result.as_deref().map_or(0, count_expression_names)
        }
        Expression::Cast(cast) => {
            count_expression_names(&cast.expression)
                + count_name(&cast.data_type.name)
                + cast
                    .data_type
                    .arguments
                    .iter()
                    .map(count_expression_names)
                    .sum::<usize>()
                + cast.style.as_deref().map_or(0, count_expression_names)
        }
        Expression::Is {
            expression, value, ..
        } => count_expression_names(expression) + count_expression_names(value),
        Expression::In {
            expression, values, ..
        } => {
            count_expression_names(expression)
                + match values {
                    InValues::Expressions(values) => {
                        values.iter().map(count_expression_names).sum()
                    }
                    InValues::Subquery(query) => count_select_names(query),
                }
        }
        Expression::Between {
            expression,
            lower,
            upper,
            ..
        } => {
            count_expression_names(expression)
                + count_expression_names(lower)
                + count_expression_names(upper)
        }
        Expression::Like {
            expression,
            pattern,
            escape,
            ..
        } => {
            count_expression_names(expression)
                + count_expression_names(pattern)
                + escape.as_deref().map_or(0, count_expression_names)
        }
        Expression::Exists { query, .. } | Expression::Subquery { query, .. } => {
            count_select_names(query)
        }
        Expression::Collate {
            expression,
            collation,
            ..
        } => count_expression_names(expression) + count_name(collation),
        Expression::AtTimeZone {
            expression,
            time_zone,
            ..
        } => count_expression_names(expression) + count_expression_names(time_zone),
    }
}

fn count_name(name: &Name) -> usize {
    usize::from(!name.parts.is_empty())
}

fn count_select_names(select: &tsql_model::SelectStatement) -> usize {
    let with_clause = select
        .with_clause
        .iter()
        .flat_map(|clause| &clause.ctes)
        .map(|cte| count_select_names(&cte.query))
        .sum::<usize>();
    let top = select
        .top
        .iter()
        .map(|top| count_expression_names(&top.expression))
        .sum::<usize>();
    let items = select
        .items
        .iter()
        .map(|item| count_expression_names(&item.expression))
        .sum::<usize>();
    let into = select.into.iter().map(count_name).sum::<usize>();
    let from = select
        .from
        .iter()
        .map(count_from_source_names)
        .sum::<usize>();
    let clauses = select
        .where_clause
        .iter()
        .chain(select.group_by.iter())
        .chain(select.having.iter())
        .map(count_expression_names)
        .sum::<usize>();
    let sets = select
        .set_operands
        .iter()
        .map(|operand| count_select_names(&operand.query))
        .sum::<usize>();
    let order = select
        .order_by
        .iter()
        .map(|item| count_expression_names(&item.expression))
        .sum::<usize>();
    let offset = select
        .offset_fetch
        .iter()
        .map(|offset| {
            count_expression_names(&offset.offset)
                + offset
                    .fetch
                    .iter()
                    .map(count_expression_names)
                    .sum::<usize>()
        })
        .sum::<usize>();
    let options = select
        .option
        .iter()
        .chain(select.for_clause.iter().flat_map(|clause| &clause.options))
        .flat_map(|option| &option.arguments)
        .map(count_expression_names)
        .sum::<usize>();
    with_clause + top + items + into + from + clauses + sets + order + offset + options
}

fn count_vector_search_table_names(table: &VectorSearchTable) -> usize {
    match table {
        VectorSearchTable::Named { name, hints } => {
            count_name(name)
                + hints
                    .iter()
                    .flat_map(|hint| &hint.arguments)
                    .map(count_expression_names)
                    .sum::<usize>()
        }
        VectorSearchTable::Variable { .. } => 0,
        VectorSearchTable::Function(function) => {
            count_name(&function.name)
                + function
                    .arguments
                    .iter()
                    .map(count_expression_names)
                    .sum::<usize>()
        }
    }
}

fn count_from_source_names(source: &FromSource) -> usize {
    match source {
        FromSource::Named { name, hints, .. } => {
            count_name(name)
                + hints
                    .iter()
                    .flat_map(|hint| &hint.arguments)
                    .map(count_expression_names)
                    .sum::<usize>()
        }
        FromSource::Derived { query, .. } => count_select_names(query),
        FromSource::Function { function, .. } => {
            count_name(&function.name)
                + function
                    .arguments
                    .iter()
                    .map(count_expression_names)
                    .sum::<usize>()
        }
        FromSource::Error { .. } => 0,
        FromSource::VectorSearch {
            table,
            similar_to,
            top_n,
            ..
        } => {
            count_vector_search_table_names(table)
                + count_expression_names(similar_to)
                + top_n.as_ref().map_or(0, count_expression_names)
        }
        FromSource::OpenJson(open_json) => {
            1 + count_expression_names(&open_json.json)
                + open_json
                    .path
                    .iter()
                    .map(count_expression_names)
                    .sum::<usize>()
                + open_json
                    .columns
                    .iter()
                    .map(|column| {
                        1 + count_name(&column.data_type.name)
                            + column
                                .data_type
                                .arguments
                                .iter()
                                .map(count_expression_names)
                                .sum::<usize>()
                            + column.collation.iter().map(count_name).sum::<usize>()
                    })
                    .sum::<usize>()
        }
        FromSource::Join {
            left,
            right,
            condition,
            ..
        } => {
            count_from_source_names(left)
                + count_from_source_names(right)
                + condition
                    .iter()
                    .map(|condition| match condition {
                        tsql_model::JoinCondition::On(expression) => {
                            count_expression_names(expression)
                        }
                        tsql_model::JoinCondition::Using(names) => {
                            names.iter().map(count_name).sum()
                        }
                    })
                    .sum::<usize>()
        }
        FromSource::Apply { left, right, .. } => {
            count_from_source_names(left) + count_from_source_names(right)
        }
        FromSource::Pivot {
            source,
            aggregate,
            value,
            columns,
            ..
        } => {
            count_from_source_names(source)
                + count_expression_names(aggregate)
                + count_expression_names(value)
                + columns.iter().map(count_expression_names).sum::<usize>()
        }
        FromSource::Values { rows, .. } => rows
            .iter()
            .flat_map(|row| &row.values)
            .map(count_expression_names)
            .sum(),
    }
}

#[allow(clippy::too_many_lines)]
fn count_statement_names(statement: &Statement) -> usize {
    match statement {
        Statement::Select(select) => count_select_names(select),
        Statement::Insert(insert) => {
            count_name(&insert.target)
                + insert
                    .output
                    .iter()
                    .map(|output| {
                        output
                            .items
                            .iter()
                            .map(|item| count_expression_names(&item.expression))
                            .sum::<usize>()
                    })
                    .sum::<usize>()
                + count_insert_source_names(&insert.source)
        }
        Statement::Update(update) => {
            count_name(&update.target.name)
                + update
                    .assignments
                    .iter()
                    .map(|assignment| {
                        count_name(&assignment.target) + count_expression_names(&assignment.value)
                    })
                    .sum::<usize>()
                + update
                    .from
                    .iter()
                    .map(count_from_source_names)
                    .sum::<usize>()
                + update
                    .where_clause
                    .iter()
                    .map(count_expression_names)
                    .sum::<usize>()
        }
        Statement::Delete(delete) => {
            count_name(&delete.target.name)
                + delete
                    .from
                    .iter()
                    .map(count_from_source_names)
                    .sum::<usize>()
                + delete
                    .where_clause
                    .iter()
                    .map(count_expression_names)
                    .sum::<usize>()
        }
        Statement::Merge(merge) => {
            count_name(&merge.target.name)
                + count_from_source_names(&merge.source)
                + count_expression_names(&merge.on)
                + merge
                    .when_clauses
                    .iter()
                    .map(|clause| {
                        clause
                            .condition
                            .iter()
                            .map(count_expression_names)
                            .sum::<usize>()
                            + match &clause.action {
                                MergeAction::Update { assignments, .. } => assignments
                                    .iter()
                                    .map(|assignment| {
                                        count_name(&assignment.target)
                                            + count_expression_names(&assignment.value)
                                    })
                                    .sum(),
                                MergeAction::Insert { values, .. } => {
                                    values.iter().map(count_expression_names).sum()
                                }
                                MergeAction::Delete { .. } => 0,
                            }
                    })
                    .sum::<usize>()
        }
        Statement::Declare(declare) => declare
            .declarations
            .iter()
            .map(|declaration| match declaration {
                Declaration::Variable {
                    data_type, value, ..
                } => {
                    data_type
                        .iter()
                        .map(|data_type| {
                            count_name(&data_type.name)
                                + data_type
                                    .arguments
                                    .iter()
                                    .map(count_expression_names)
                                    .sum::<usize>()
                        })
                        .sum::<usize>()
                        + value
                            .iter()
                            .map(|value| count_expression_names(value))
                            .sum::<usize>()
                }
                Declaration::Cursor { query, .. } => {
                    query.iter().map(|query| count_select_names(query)).sum()
                }
            })
            .sum(),
        Statement::Set(statement) => count_expression_names(&statement.value),
        Statement::Print(statement) => count_expression_names(&statement.value),
        Statement::Return(statement) => statement.value.iter().map(count_expression_names).sum(),
        Statement::Block(statement) => statement.statements.iter().map(count_statement_names).sum(),
        Statement::If(statement) => {
            count_expression_names(&statement.condition)
                + count_statement_names(&statement.then_branch)
                + statement
                    .else_branch
                    .iter()
                    .map(|statement| count_statement_names(statement))
                    .sum::<usize>()
        }
        Statement::While(statement) => {
            count_expression_names(&statement.condition) + count_statement_names(&statement.body)
        }
        Statement::TryCatch(statement) => {
            statement
                .try_block
                .statements
                .iter()
                .map(count_statement_names)
                .sum::<usize>()
                + statement
                    .catch_block
                    .statements
                    .iter()
                    .map(count_statement_names)
                    .sum::<usize>()
        }
        Statement::Throw(statement) => statement
            .error_number
            .iter()
            .chain(statement.message.iter())
            .chain(statement.state.iter())
            .map(count_expression_names)
            .sum(),
        Statement::Raiserror(statement) => {
            count_expression_names(&statement.message)
                + count_expression_names(&statement.severity)
                + count_expression_names(&statement.state)
                + statement
                    .arguments
                    .iter()
                    .map(count_expression_names)
                    .sum::<usize>()
        }
        Statement::WaitFor(statement) => count_expression_names(&statement.value),
        Statement::BeginConversationTimer(statement) => {
            count_expression_names(&statement.handle) + count_expression_names(&statement.timeout)
        }
        Statement::Execute(statement) => count_execute_source_names(&statement.source),
        Statement::Ddl(statement) => count_ddl_names(&statement.object),
        Statement::Permission(statement) => {
            statement
                .target
                .iter()
                .map(|target| count_name(&target.name))
                .sum::<usize>()
                + statement.principals.iter().map(count_name).sum::<usize>()
                + statement.as_principal.iter().map(count_name).sum::<usize>()
        }
        Statement::Empty { .. }
        | Statement::Error { .. }
        | Statement::Unknown { .. }
        | Statement::Break { .. }
        | Statement::Continue { .. }
        | Statement::Transaction(_)
        | Statement::Goto(_)
        | Statement::Label(_)
        | Statement::Cursor(_)
        | Statement::Specialized(_) => 0,
    }
}

fn count_insert_source_names(source: &InsertSource) -> usize {
    match source {
        InsertSource::Values { rows, .. } => rows
            .iter()
            .flat_map(|row| &row.values)
            .map(count_expression_names)
            .sum(),
        InsertSource::Select(select) => count_select_names(select),
        InsertSource::Execute(source) => count_execute_source_names(source),
        InsertSource::DefaultValues { .. } => 0,
    }
}

fn count_execute_source_names(source: &tsql_model::ExecuteSource) -> usize {
    (match &source.target {
        tsql_model::ExecuteTarget::Procedure(name) => count_name(name),
        tsql_model::ExecuteTarget::Dynamic(expression) => count_expression_names(expression),
    }) + source
        .arguments
        .iter()
        .map(|argument| count_expression_names(&argument.value))
        .sum::<usize>()
        + source.at_server.iter().map(count_name).sum::<usize>()
}

fn count_ddl_names(object: &DdlObject) -> usize {
    match object {
        DdlObject::Schema(value) => {
            count_name(&value.name)
                + value.authorization.iter().map(count_name).sum::<usize>()
                + value
                    .transfer
                    .iter()
                    .map(|transfer| count_name(&transfer.target))
                    .sum::<usize>()
        }
        DdlObject::Table(value) => count_name(&value.name),
        DdlObject::Index(value) => value.table.iter().map(count_name).sum::<usize>(),
        DdlObject::View(value) => {
            count_name(&value.name)
                + value
                    .query
                    .iter()
                    .map(|query| count_select_names(query))
                    .sum::<usize>()
        }
        DdlObject::Synonym(value) => {
            count_name(&value.name) + value.target.iter().map(count_name).sum::<usize>()
        }
        DdlObject::Sequence(value) => count_name(&value.name),
        DdlObject::Program(value) => {
            count_name(&value.name) + value.body.iter().map(count_statement_names).sum::<usize>()
        }
        DdlObject::Trigger(value) => {
            count_name(&value.name)
                + value.target.iter().map(count_name).sum::<usize>()
                + value.body.iter().map(count_statement_names).sum::<usize>()
        }
        DdlObject::Type(value) => count_name(&value.name),
        DdlObject::Principal(value) => count_name(&value.name),
    }
}

#[allow(clippy::too_many_lines)]
fn invalidate_statement_name(statement: &mut Statement, target: &mut usize) -> bool {
    let take = |name: &mut Name, target: &mut usize| {
        if *target == 0 {
            name.parts.clear();
            true
        } else {
            *target -= 1;
            false
        }
    };

    match statement {
        Statement::Select(select) => invalidate_select_name(select, target),
        Statement::Insert(insert) => {
            take(&mut insert.target, target)
                || insert
                    .output
                    .iter_mut()
                    .flat_map(|output| &mut output.items)
                    .any(|item| invalidate_expression_name(&mut item.expression, target))
                || invalidate_insert_source_name(&mut insert.source, target)
        }
        Statement::Update(update) => {
            take(&mut update.target.name, target)
                || update.assignments.iter_mut().any(|assignment| {
                    take(&mut assignment.target, target)
                        || invalidate_expression_name(&mut assignment.value, target)
                })
                || update
                    .from
                    .iter_mut()
                    .any(|source| invalidate_from_source_name(source, target))
                || update
                    .where_clause
                    .iter_mut()
                    .any(|expression| invalidate_expression_name(expression, target))
        }
        Statement::Delete(delete) => {
            take(&mut delete.target.name, target)
                || delete
                    .from
                    .iter_mut()
                    .any(|source| invalidate_from_source_name(source, target))
                || delete
                    .where_clause
                    .iter_mut()
                    .any(|expression| invalidate_expression_name(expression, target))
        }
        Statement::Merge(merge) => {
            take(&mut merge.target.name, target)
                || invalidate_from_source_name(&mut merge.source, target)
                || invalidate_expression_name(&mut merge.on, target)
                || merge.when_clauses.iter_mut().any(|clause| {
                    clause
                        .condition
                        .iter_mut()
                        .any(|condition| invalidate_expression_name(condition, target))
                        || match &mut clause.action {
                            MergeAction::Update { assignments, .. } => {
                                assignments.iter_mut().any(|assignment| {
                                    take(&mut assignment.target, target)
                                        || invalidate_expression_name(&mut assignment.value, target)
                                })
                            }
                            MergeAction::Insert { values, .. } => values
                                .iter_mut()
                                .any(|value| invalidate_expression_name(value, target)),
                            MergeAction::Delete { .. } => false,
                        }
                })
        }
        Statement::Declare(declare) => {
            declare
                .declarations
                .iter_mut()
                .any(|declaration| match declaration {
                    Declaration::Variable {
                        data_type, value, ..
                    } => {
                        data_type.iter_mut().any(|data_type| {
                            take(&mut data_type.name, target)
                                || data_type
                                    .arguments
                                    .iter_mut()
                                    .any(|argument| invalidate_expression_name(argument, target))
                        }) || value
                            .iter_mut()
                            .any(|value| invalidate_expression_name(value, target))
                    }
                    Declaration::Cursor { query, .. } => query
                        .iter_mut()
                        .any(|query| invalidate_select_name(query, target)),
                })
        }
        Statement::Set(statement) => invalidate_expression_name(&mut statement.value, target),
        Statement::Print(statement) => invalidate_expression_name(&mut statement.value, target),
        Statement::Return(statement) => statement
            .value
            .iter_mut()
            .any(|value| invalidate_expression_name(value, target)),
        Statement::Block(statement) => statement
            .statements
            .iter_mut()
            .any(|statement| invalidate_statement_name(statement, target)),
        Statement::If(statement) => {
            invalidate_expression_name(&mut statement.condition, target)
                || invalidate_statement_name(&mut statement.then_branch, target)
                || statement
                    .else_branch
                    .iter_mut()
                    .any(|statement| invalidate_statement_name(statement, target))
        }
        Statement::While(statement) => {
            invalidate_expression_name(&mut statement.condition, target)
                || invalidate_statement_name(&mut statement.body, target)
        }
        Statement::TryCatch(statement) => {
            statement
                .try_block
                .statements
                .iter_mut()
                .any(|statement| invalidate_statement_name(statement, target))
                || statement
                    .catch_block
                    .statements
                    .iter_mut()
                    .any(|statement| invalidate_statement_name(statement, target))
        }
        Statement::Throw(statement) => statement
            .error_number
            .iter_mut()
            .chain(statement.message.iter_mut())
            .chain(statement.state.iter_mut())
            .any(|expression| invalidate_expression_name(expression, target)),
        Statement::Raiserror(statement) => {
            invalidate_expression_name(&mut statement.message, target)
                || invalidate_expression_name(&mut statement.severity, target)
                || invalidate_expression_name(&mut statement.state, target)
                || statement
                    .arguments
                    .iter_mut()
                    .any(|argument| invalidate_expression_name(argument, target))
        }
        Statement::WaitFor(statement) => invalidate_expression_name(&mut statement.value, target),
        Statement::BeginConversationTimer(statement) => {
            invalidate_expression_name(&mut statement.handle, target)
                || invalidate_expression_name(&mut statement.timeout, target)
        }
        Statement::Execute(statement) => {
            invalidate_execute_source_name(&mut statement.source, target)
        }
        Statement::Ddl(statement) => invalidate_ddl_name(&mut statement.object, target),
        Statement::Permission(statement) => {
            statement
                .target
                .iter_mut()
                .any(|permission_target| take(&mut permission_target.name, target))
                || statement
                    .principals
                    .iter_mut()
                    .any(|principal| take(principal, target))
                || statement
                    .as_principal
                    .iter_mut()
                    .any(|principal| take(principal, target))
        }
        Statement::Empty { .. }
        | Statement::Error { .. }
        | Statement::Unknown { .. }
        | Statement::Break { .. }
        | Statement::Continue { .. }
        | Statement::Transaction(_)
        | Statement::Goto(_)
        | Statement::Label(_)
        | Statement::Cursor(_)
        | Statement::Specialized(_) => false,
    }
}

fn invalidate_insert_source_name(source: &mut InsertSource, target: &mut usize) -> bool {
    match source {
        InsertSource::Values { rows, .. } => rows
            .iter_mut()
            .flat_map(|row| &mut row.values)
            .any(|value| invalidate_expression_name(value, target)),
        InsertSource::Select(select) => invalidate_select_name(select, target),
        InsertSource::Execute(source) => invalidate_execute_source_name(source, target),
        InsertSource::DefaultValues { .. } => false,
    }
}

fn invalidate_execute_source_name(
    source: &mut tsql_model::ExecuteSource,
    target: &mut usize,
) -> bool {
    let take = |name: &mut Name, target: &mut usize| {
        if *target == 0 {
            name.parts.clear();
            true
        } else {
            *target -= 1;
            false
        }
    };
    let target_invalidated = match &mut source.target {
        tsql_model::ExecuteTarget::Procedure(name) => take(name, target),
        tsql_model::ExecuteTarget::Dynamic(expression) => {
            invalidate_expression_name(expression, target)
        }
    };
    target_invalidated
        || source
            .arguments
            .iter_mut()
            .any(|argument| invalidate_expression_name(&mut argument.value, target))
        || source.at_server.iter_mut().any(|name| take(name, target))
}

fn invalidate_ddl_name(object: &mut DdlObject, target: &mut usize) -> bool {
    let take = |name: &mut Name, target: &mut usize| {
        if *target == 0 {
            name.parts.clear();
            true
        } else {
            *target -= 1;
            false
        }
    };
    match object {
        DdlObject::Schema(value) => {
            take(&mut value.name, target)
                || value
                    .authorization
                    .iter_mut()
                    .any(|name| take(name, target))
                || value
                    .transfer
                    .iter_mut()
                    .any(|transfer| take(&mut transfer.target, target))
        }
        DdlObject::Table(value) => take(&mut value.name, target),
        DdlObject::Index(value) => value.table.iter_mut().any(|name| take(name, target)),
        DdlObject::View(value) => {
            take(&mut value.name, target)
                || value
                    .query
                    .iter_mut()
                    .any(|query| invalidate_select_name(query, target))
        }
        DdlObject::Synonym(value) => {
            take(&mut value.name, target) || value.target.iter_mut().any(|name| take(name, target))
        }
        DdlObject::Sequence(value) => take(&mut value.name, target),
        DdlObject::Program(value) => {
            take(&mut value.name, target)
                || value
                    .body
                    .iter_mut()
                    .any(|statement| invalidate_statement_name(statement, target))
        }
        DdlObject::Trigger(value) => {
            take(&mut value.name, target)
                || value.target.iter_mut().any(|name| take(name, target))
                || value
                    .body
                    .iter_mut()
                    .any(|statement| invalidate_statement_name(statement, target))
        }
        DdlObject::Type(value) => take(&mut value.name, target),
        DdlObject::Principal(value) => take(&mut value.name, target),
    }
}
#[allow(clippy::too_many_lines)]
fn invalidate_expression_name(expression: &mut Expression, target: &mut usize) -> bool {
    let take = |name: &mut Name, target: &mut usize| {
        if *target == 0 {
            name.parts.clear();
            true
        } else {
            *target -= 1;
            false
        }
    };

    match expression {
        Expression::Name(name)
        | Expression::Wildcard {
            qualifier: Some(name),
            ..
        } => take(name, target),
        Expression::Wildcard {
            qualifier: None, ..
        }
        | Expression::Variable { .. }
        | Expression::Literal(_)
        | Expression::Match { .. } => false,
        Expression::Unary { operand, .. }
        | Expression::Parenthesized {
            expression: operand,
            ..
        } => invalidate_expression_name(operand, target),
        Expression::Binary { left, right, .. } | Expression::IsDistinctFrom { left, right, .. } => {
            invalidate_expression_name(left, target) || invalidate_expression_name(right, target)
        }
        Expression::Function(function) => {
            take(&mut function.name, target)
                || function
                    .arguments
                    .iter_mut()
                    .any(|argument| invalidate_expression_name(argument, target))
                || function
                    .over
                    .iter_mut()
                    .flat_map(|window| &mut window.partition_by)
                    .any(|expression| invalidate_expression_name(expression, target))
                || function
                    .over
                    .iter_mut()
                    .flat_map(|window| &mut window.order_by)
                    .any(|item| invalidate_expression_name(&mut item.expression, target))
        }
        Expression::JsonConstructor(constructor) => match &mut constructor.values {
            tsql_parser::JsonConstructorValues::Array(values) => values
                .iter_mut()
                .any(|value| invalidate_expression_name(value, target)),
            tsql_parser::JsonConstructorValues::Object(pairs) => {
                pairs.iter_mut().any(|(key, value)| {
                    invalidate_expression_name(key, target)
                        || invalidate_expression_name(value, target)
                })
            }
        },
        Expression::FullTextPredicate(predicate) => {
            let target_invalid = match &mut predicate.target {
                tsql_parser::FullTextTarget::Column(column) => take(column, target),
                tsql_parser::FullTextTarget::Columns(columns) => {
                    columns.iter_mut().any(|column| take(column, target))
                }
                tsql_parser::FullTextTarget::Wildcard(qualifier) => qualifier
                    .iter_mut()
                    .any(|qualifier| take(qualifier, target)),
                tsql_parser::FullTextTarget::Property { column, property } => {
                    take(column, target) || invalidate_expression_name(property, target)
                }
            };
            target_invalid
                || invalidate_expression_name(&mut predicate.search, target)
                || predicate
                    .language
                    .iter_mut()
                    .any(|language| invalidate_expression_name(language, target))
        }
        Expression::Case {
            operand,
            branches,
            else_result,
            ..
        } => {
            operand
                .iter_mut()
                .any(|expression| invalidate_expression_name(expression, target))
                || branches.iter_mut().any(|branch| {
                    invalidate_expression_name(&mut branch.condition, target)
                        || invalidate_expression_name(&mut branch.result, target)
                })
                || else_result
                    .iter_mut()
                    .any(|expression| invalidate_expression_name(expression, target))
        }
        Expression::Cast(cast) => {
            invalidate_expression_name(&mut cast.expression, target)
                || take(&mut cast.data_type.name, target)
                || cast
                    .data_type
                    .arguments
                    .iter_mut()
                    .any(|argument| invalidate_expression_name(argument, target))
                || cast
                    .style
                    .iter_mut()
                    .any(|style| invalidate_expression_name(style, target))
        }
        Expression::Is {
            expression, value, ..
        } => {
            invalidate_expression_name(expression, target)
                || invalidate_expression_name(value, target)
        }
        Expression::In {
            expression, values, ..
        } => {
            invalidate_expression_name(expression, target)
                || match values {
                    InValues::Expressions(values) => values
                        .iter_mut()
                        .any(|value| invalidate_expression_name(value, target)),
                    InValues::Subquery(query) => invalidate_select_name(query, target),
                }
        }
        Expression::Between {
            expression,
            lower,
            upper,
            ..
        } => {
            invalidate_expression_name(expression, target)
                || invalidate_expression_name(lower, target)
                || invalidate_expression_name(upper, target)
        }
        Expression::Like {
            expression,
            pattern,
            escape,
            ..
        } => {
            invalidate_expression_name(expression, target)
                || invalidate_expression_name(pattern, target)
                || escape
                    .iter_mut()
                    .any(|escape| invalidate_expression_name(escape, target))
        }
        Expression::Exists { query, .. } | Expression::Subquery { query, .. } => {
            invalidate_select_name(query, target)
        }
        Expression::Collate {
            expression,
            collation,
            ..
        } => invalidate_expression_name(expression, target) || take(collation, target),
        Expression::AtTimeZone {
            expression,
            time_zone,
            ..
        } => {
            invalidate_expression_name(expression, target)
                || invalidate_expression_name(time_zone, target)
        }
    }
}

fn invalidate_select_name(select: &mut tsql_model::SelectStatement, target: &mut usize) -> bool {
    let take = |name: &mut Name, target: &mut usize| {
        if *target == 0 {
            name.parts.clear();
            true
        } else {
            *target -= 1;
            false
        }
    };

    if select
        .with_clause
        .iter_mut()
        .flat_map(|clause| &mut clause.ctes)
        .any(|cte| invalidate_select_name(&mut cte.query, target))
    {
        return true;
    }
    select
        .top
        .iter_mut()
        .any(|top| invalidate_expression_name(&mut top.expression, target))
        || select
            .items
            .iter_mut()
            .any(|item| invalidate_expression_name(&mut item.expression, target))
        || select.into.iter_mut().any(|name| take(name, target))
        || select
            .from
            .iter_mut()
            .any(|source| invalidate_from_source_name(source, target))
        || select
            .where_clause
            .iter_mut()
            .chain(select.group_by.iter_mut())
            .chain(select.having.iter_mut())
            .any(|expression| invalidate_expression_name(expression, target))
        || select
            .set_operands
            .iter_mut()
            .any(|operand| invalidate_select_name(&mut operand.query, target))
        || select
            .order_by
            .iter_mut()
            .any(|item| invalidate_expression_name(&mut item.expression, target))
        || select.offset_fetch.iter_mut().any(|offset| {
            invalidate_expression_name(&mut offset.offset, target)
                || offset
                    .fetch
                    .iter_mut()
                    .any(|fetch| invalidate_expression_name(fetch, target))
        })
        || select
            .option
            .iter_mut()
            .chain(
                select
                    .for_clause
                    .iter_mut()
                    .flat_map(|clause| &mut clause.options),
            )
            .flat_map(|option| &mut option.arguments)
            .any(|argument| invalidate_expression_name(argument, target))
}

fn invalidate_from_source_name(source: &mut FromSource, target: &mut usize) -> bool {
    let take = |name: &mut Name, target: &mut usize| {
        if *target == 0 {
            name.parts.clear();
            true
        } else {
            *target -= 1;
            false
        }
    };

    match source {
        FromSource::Named { name, hints, .. } => {
            take(name, target)
                || hints
                    .iter_mut()
                    .flat_map(|hint| &mut hint.arguments)
                    .any(|argument| invalidate_expression_name(argument, target))
        }
        FromSource::Derived { query, .. } => invalidate_select_name(query, target),
        FromSource::Function { function, .. } => {
            take(&mut function.name, target)
                || function
                    .arguments
                    .iter_mut()
                    .any(|argument| invalidate_expression_name(argument, target))
        }
        FromSource::Error { .. } => false,
        FromSource::VectorSearch {
            table,
            similar_to,
            top_n,
            ..
        } => {
            (match table {
                VectorSearchTable::Named { name, hints } => {
                    take(name, target)
                        || hints
                            .iter_mut()
                            .flat_map(|hint| &mut hint.arguments)
                            .any(|argument| invalidate_expression_name(argument, target))
                }
                VectorSearchTable::Variable { .. } => false,
                VectorSearchTable::Function(function) => {
                    take(&mut function.name, target)
                        || function
                            .arguments
                            .iter_mut()
                            .any(|argument| invalidate_expression_name(argument, target))
                }
            }) || invalidate_expression_name(similar_to, target)
                || top_n
                    .as_mut()
                    .is_some_and(|expression| invalidate_expression_name(expression, target))
        }
        FromSource::OpenJson(open_json) => invalidate_open_json_name(open_json, target),
        FromSource::Join {
            left,
            right,
            condition,
            ..
        } => {
            invalidate_from_source_name(left, target)
                || invalidate_from_source_name(right, target)
                || condition.iter_mut().any(|condition| match condition {
                    tsql_model::JoinCondition::On(expression) => {
                        invalidate_expression_name(expression, target)
                    }
                    tsql_model::JoinCondition::Using(names) => {
                        names.iter_mut().any(|name| take(name, target))
                    }
                })
        }
        FromSource::Apply { left, right, .. } => {
            invalidate_from_source_name(left, target) || invalidate_from_source_name(right, target)
        }
        FromSource::Pivot {
            source,
            aggregate,
            value,
            columns,
            ..
        } => {
            invalidate_from_source_name(source, target)
                || invalidate_expression_name(aggregate, target)
                || invalidate_expression_name(value, target)
                || columns
                    .iter_mut()
                    .any(|column| invalidate_expression_name(column, target))
        }
        FromSource::Values { rows, .. } => rows
            .iter_mut()
            .flat_map(|row| &mut row.values)
            .any(|value| invalidate_expression_name(value, target)),
    }
}

fn invalidate_open_json_name(open_json: &mut OpenJsonSource, target: &mut usize) -> bool {
    let take = |name: &mut Name, target: &mut usize| {
        if *target == 0 {
            name.parts.clear();
            true
        } else {
            *target -= 1;
            false
        }
    };
    if *target == 0 {
        open_json.name.text.clear();
        true
    } else {
        *target -= 1;
        invalidate_expression_name(&mut open_json.json, target)
            || open_json
                .path
                .iter_mut()
                .any(|path| invalidate_expression_name(path, target))
            || open_json.columns.iter_mut().any(|column| {
                if *target == 0 {
                    column.name.text.clear();
                    return true;
                }
                *target -= 1;
                take(&mut column.data_type.name, target)
                    || column
                        .data_type
                        .arguments
                        .iter_mut()
                        .any(|argument| invalidate_expression_name(argument, target))
                    || column
                        .collation
                        .as_mut()
                        .is_some_and(|collation| take(collation, target))
            })
    }
}
