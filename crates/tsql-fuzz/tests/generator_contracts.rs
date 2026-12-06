use std::path::Path;

use tsql_differential::Corpus;
use tsql_model::{
    CursorStatement, Declaration, Expression, FromSource, InValues, InsertSource, JoinCondition,
    Literal, LiteralKind, MergeAction, MergeMatchType, Name, SortDirection, TableConstraintKind,
    WindowFrameBound, WindowFrameDirection,
};
use tsql_parser::{DdlObject, Script, Statement, TableElement, TsqlParser};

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
                    Statement::Specialized(specialized) if !specialized.tokens.is_empty() => {
                        mutate("empty specialized tokens", &|statement| {
                            let Statement::Specialized(specialized) = statement else {
                                return;
                            };
                            specialized.tokens.clear();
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
                        if select.top.is_some() {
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
                    else_result,
                    ..
                } = expression
                else {
                    panic!("expected CASE");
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
            "SELECT 1 IS NOT NULL, 1 IN (1), 1 BETWEEN 0 AND 2, 1 LIKE 'x%' ESCAPE '!'",
            &(|expression: &mut Expression| {
                match expression {
                    Expression::Is { not, .. }
                    | Expression::In { not, .. }
                    | Expression::Between { not, .. }
                    | Expression::Like { not, .. } => *not = !*not,
                    _ => panic!("expected predicate"),
                }
                if let Expression::Like { escape, .. } = expression {
                    *escape = None;
                }
            }),
        ),
        (
            "SELECT NOT EXISTS (SELECT 1)",
            &(|expression: &mut Expression| {
                let expression = if let Expression::Unary { operand, .. } = expression {
                    operand.as_mut()
                } else {
                    expression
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
