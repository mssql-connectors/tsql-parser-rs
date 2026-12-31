use tsql_api::{walk_script, AstVisitor, Generator, Lexer, Parser};
use tsql_differential::StatementFingerprint;
use tsql_engine::{HandwrittenGenerator, HandwrittenParser};
use tsql_lexer::TsqlLexer;
use tsql_model::{
    CursorAction, CursorStatement, Declaration, DelayedDurability, Dialect, ExecuteTarget,
    Expression, FetchDirection, Literal, LiteralKind, Source, Span, SqlServerVersion, Statement,
    TransactionAction,
};

fn parse(
    sql: &str,
    version: SqlServerVersion,
) -> (tsql_model::Script, Vec<tsql_model::Diagnostic>) {
    let source = Source::new("procedural-integration", "procedural.sql", sql);
    let dialect = Dialect::sql_server(version);
    let lexed = TsqlLexer.lex(&source, &dialect).expect("source lexes");
    let parsed = HandwrittenParser
        .parse(&source, &dialect, lexed)
        .expect("procedural framing parses");
    (parsed.script, parsed.diagnostics)
}

fn without_spans(statement: &Statement) -> serde_json::Value {
    let mut value = serde_json::to_value(StatementFingerprint::from(statement))
        .expect("fingerprint serializes");
    remove_spans(&mut value);
    value
}

fn remove_spans(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Object(object) => {
            object.remove("span");
            for child in object.values_mut() {
                remove_spans(child);
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                remove_spans(item);
            }
        }
        _ => {}
    }
}

fn description_text(description: &tsql_model::Expression) -> &str {
    match description {
        tsql_model::Expression::Literal(literal) => &literal.text,
        tsql_model::Expression::Variable { text, .. } => text,
        other => panic!("unexpected mark description {other:?}"),
    }
}

fn assert_round_trip(sql: &str) {
    let dialect = Dialect::sql_server(SqlServerVersion::SqlServer2025);
    let (script, diagnostics) = parse(sql, SqlServerVersion::SqlServer2025);
    assert_eq!(diagnostics, [], "{sql}");
    let expected: Vec<_> = script.batches[0]
        .statements
        .iter()
        .filter(|statement| !matches!(statement, Statement::Empty { .. }))
        .map(without_spans)
        .collect();
    let generated = HandwrittenGenerator
        .generate(&script, &dialect)
        .expect("procedural SQL generates");
    let (reparsed, reparsed_diagnostics) = parse(&generated, SqlServerVersion::SqlServer2025);
    assert_eq!(reparsed_diagnostics, [], "{generated}");
    let actual: Vec<_> = reparsed.batches[0]
        .statements
        .iter()
        .filter(|statement| !matches!(statement, Statement::Empty { .. }))
        .map(without_spans)
        .collect();
    assert_eq!(expected, actual, "{generated}");
    assert_eq!(
        HandwrittenGenerator
            .generate(&reparsed, &dialect)
            .expect("reparsed procedural SQL generates"),
        generated
    );
}

#[test]
fn parses_variables_assignments_select_assignment_print_and_return_in_both_profiles() {
    for version in [
        SqlServerVersion::SqlServer2022,
        SqlServerVersion::SqlServer2025,
    ] {
        let sql = "DECLARE @id int = 1, @name varchar(20) = 'x'; \
                   SET @id += 2; SELECT @name = name FROM dbo.items WHERE id = @id; \
                   PRINT @name; RETURN @id;";
        let (script, diagnostics) = parse(sql, version);
        assert_eq!(diagnostics, [], "{version:?}");
        assert!(matches!(
            &script.batches[0].statements[0],
            Statement::Declare(statement) if statement.declarations.len() == 2
        ));
        let select = script.batches[0]
            .statements
            .iter()
            .find_map(|statement| match statement {
                Statement::Select(select) => Some(select),
                _ => None,
            })
            .expect("SELECT statement");
        assert_eq!(
            select.items[0]
                .assignment
                .as_ref()
                .map(|item| item.text.as_str()),
            Some("@name")
        );
    }
}

#[test]
fn parses_nested_blocks_branches_loops_and_control_keywords() {
    let sql = "IF @enabled = 1 BEGIN \
                 WHILE @remaining > 0 BEGIN \
                   SET @remaining -= 1; \
                   IF @remaining = 1 CONTINUE; \
                   IF @remaining = 0 BREAK; \
                 END \
               END ELSE GOTO done; \
               done: RETURN 0;";
    let (script, diagnostics) = parse(sql, SqlServerVersion::SqlServer2025);
    assert_eq!(diagnostics, []);
    let Statement::If(statement) = &script.batches[0].statements[0] else {
        panic!("expected IF");
    };
    assert!(statement.else_branch.is_some());
    assert!(matches!(*statement.then_branch, Statement::Block(_)));
}

#[test]
fn parses_try_catch_throw_and_raiserror() {
    let sql = "BEGIN TRY \
                 RAISERROR ('failure %d', 16, 1, @code) WITH LOG, NOWAIT; \
               END TRY \
               BEGIN CATCH \
                 THROW 50001, 'caught', 1; \
               END CATCH";
    let (script, diagnostics) = parse(sql, SqlServerVersion::SqlServer2025);
    assert_eq!(diagnostics, [], "{diagnostics:?}");
    let Statement::TryCatch(statement) = &script.batches[0].statements[0] else {
        panic!("expected TRY/CATCH");
    };
    assert_eq!(statement.try_block.statements.len(), 2);
    assert!(matches!(
        &statement.try_block.statements[0],
        Statement::Raiserror(statement) if statement.arguments.len() == 1 && statement.options.len() == 2
    ));
    assert!(matches!(
        &statement.catch_block.statements[0],
        Statement::Throw(statement)
            if statement.error_number.is_some() && statement.message.is_some() && statement.state.is_some()
    ));
}

#[test]
fn parses_transaction_waitfor_and_cursor_lifecycle() {
    let sql = "BEGIN TRANSACTION work; \
               SAVE TRANSACTION checkpoint_1; \
               DECLARE row_cursor CURSOR LOCAL FAST_FORWARD READ_ONLY FOR \
                 SELECT id, value FROM dbo.items; \
               OPEN row_cursor; FETCH NEXT FROM row_cursor INTO @id, @value; \
               CLOSE row_cursor; DEALLOCATE row_cursor; \
               WAITFOR DELAY '00:00:01'; ROLLBACK TRANSACTION work; COMMIT WORK;";
    let (script, diagnostics) = parse(sql, SqlServerVersion::SqlServer2025);
    assert_eq!(diagnostics, [], "{diagnostics:?}");
    assert!(matches!(
        &script.batches[0].statements[0],
        Statement::Transaction(statement) if statement.action == TransactionAction::Begin
    ));
    assert!(matches!(
        &script.batches[0].statements[4],
        Statement::Declare(statement)
            if matches!(&statement.declarations[0], Declaration::Cursor { options, .. } if options.len() == 2)
    ));
    assert!(matches!(
        &script.batches[0].statements[8],
        Statement::Cursor(CursorStatement::Fetch {
            direction: FetchDirection::Next,
            into,
            ..
        }) if into.len() == 2
    ));
    assert!(script.batches[0]
        .statements
        .iter()
        .any(|statement| matches!(
            statement,
            Statement::Cursor(CursorStatement::Action {
                action: CursorAction::Deallocate,
                ..
            })
        )));
}

#[test]
fn transaction_begin_modifiers_have_independent_ast_expectations() {
    for version in [
        SqlServerVersion::SqlServer2022,
        SqlServerVersion::SqlServer2025,
    ] {
        for (sql, distributed, name, description) in [
            ("BEGIN TRAN", false, None, None),
            ("BEGIN TRAN @tx", false, Some("@tx"), None),
            ("BEGIN TRAN local", false, Some("local"), None),
            ("BEGIN DISTRIBUTED TRAN", true, None, None),
            (
                "BEGIN DISTRIBUTED TRANSACTION [tx]",
                true,
                Some("[tx]"),
                None,
            ),
            ("BEGIN DISTRIBUTED TRAN @tx", true, Some("@tx"), None),
            ("BEGIN TRAN tx WITH MARK", false, Some("tx"), Some(None)),
            (
                "BEGIN TRAN tx WITH MARK 'description'",
                false,
                Some("tx"),
                Some(Some("'description'")),
            ),
            (
                "BEGIN TRAN @tx WITH MARK N'한글'",
                false,
                Some("@tx"),
                Some(Some("N'한글'")),
            ),
            (
                "BEGIN TRAN tx WITH MARK @d",
                false,
                Some("tx"),
                Some(Some("@d")),
            ),
            ("BEGIN TRAN WITH MARK 'd'", false, None, Some(Some("'d'"))),
            ("BEGIN TRAN WITH MARK", false, None, Some(None)),
            (
                "BEGIN DISTRIBUTED TRAN tx WITH MARK 'd'",
                true,
                Some("tx"),
                Some(Some("'d'")),
            ),
            (
                "BEGIN DISTRIBUTED TRANSACTION @tx WITH MARK @d",
                true,
                Some("@tx"),
                Some(Some("@d")),
            ),
            ("BEGIN DISTRIBUTED TRAN WITH MARK", true, None, Some(None)),
        ] {
            let (script, diagnostics) = parse(sql, version);
            assert_eq!(diagnostics, [], "{sql}: {diagnostics:?}");
            let Statement::Transaction(transaction) = &script.batches[0].statements[0] else {
                panic!("{sql}: expected transaction");
            };
            assert_eq!(transaction.action, TransactionAction::Begin);
            assert_eq!(transaction.distributed, distributed);
            assert_eq!(
                transaction.name.as_ref().map(|name| name.text.as_str()),
                name
            );
            assert_eq!(
                transaction
                    .mark
                    .as_ref()
                    .map(|mark| mark.description.as_ref().map(description_text)),
                description
            );
            assert_eq!(
                transaction.span,
                tsql_model::Span::new(0, sql.len()).unwrap()
            );
            if let Some(mark) = &transaction.mark {
                assert_eq!(
                    mark.span,
                    tsql_model::Span::new(sql.find("WITH").unwrap(), sql.len()).unwrap()
                );
                if let Some(description) = &mark.description {
                    assert_eq!(
                        description.span(),
                        tsql_model::Span::new(
                            sql.find(description_text(description)).unwrap(),
                            sql.len()
                        )
                        .unwrap()
                    );
                }
            }
            assert_round_trip(sql);
        }
    }
}

#[test]
fn malformed_transaction_recovers_without_eating_next_statement_or_batch() {
    for version in [
        SqlServerVersion::SqlServer2022,
        SqlServerVersion::SqlServer2025,
    ] {
        for prefix in [
            "BEGIN TRAN tx WITH",
            "BEGIN TRAN tx WITH nope",
            "BEGIN TRAN tx WITH MARK 123",
            "BEGIN TRAN tx WITH MARK '한글' extra",
            "BEGIN DISTRIBUTED",
            "COMMIT TRAN tx WITH MARK 'd'",
            "SAVE TRAN",
            "SAVE sp",
        ] {
            for suffix in ["; SELECT 1;", "\nSELECT 1;", "\nGO\nSELECT 1;", ""] {
                let sql = format!("{prefix}{suffix}");
                let (script, diagnostics) = parse(&sql, version);
                assert_eq!(diagnostics.len(), 1, "{sql}: {diagnostics:?}");
                assert_eq!(diagnostics[0].code, "PARSER_RECOVERED_ERROR", "{sql}");
                let span = tsql_model::Span::new(0, prefix.len()).unwrap();
                assert_eq!(diagnostics[0].span, Some(span), "{sql}");
                assert!(
                    matches!(&script.batches[0].statements[0], Statement::Error { span: actual, .. } if *actual == span),
                    "{sql}"
                );
                if suffix.contains("SELECT") {
                    assert!(
                        script
                            .batches
                            .iter()
                            .flat_map(|batch| &batch.statements)
                            .any(|statement| matches!(statement, Statement::Select(_))),
                        "{sql}"
                    );
                }
                if suffix.contains("GO") {
                    assert_eq!(script.batches.len(), 2, "{sql}");
                    assert!(script.batches[0].separator.is_some(), "{sql}");
                }
            }
        }
    }
}

#[test]
fn nonreserved_transaction_names_and_trigger_boundaries_remain_distinct() {
    for version in [
        SqlServerVersion::SqlServer2022,
        SqlServerVersion::SqlServer2025,
    ] {
        for word in ["enable", "disable"] {
            let prefix = format!("BEGIN TRAN {word}");
            let sql = format!("{prefix}; SELECT 1;");
            let (script, diagnostics) = parse(&sql, version);
            assert_eq!(diagnostics, [], "{sql}");
            let Statement::Transaction(transaction) = &script.batches[0].statements[0] else {
                panic!("expected transaction");
            };
            let name = transaction
                .name
                .as_ref()
                .expect("nonreserved transaction name");
            assert_eq!(name.text, word);
            assert_eq!(&sql[name.span.start..name.span.end], word);
            assert_eq!(&sql[transaction.span.start..transaction.span.end], prefix);
            assert_round_trip(&sql);

            let prefix = "BEGIN TRAN tx WITH MARK";
            let utility = format!("{word} TRIGGER dbo.tr ON dbo.t;");
            let sql = format!("{prefix}\n{utility}");
            let (script, diagnostics) = parse(&sql, version);
            assert_eq!(diagnostics, [], "{sql}");
            assert_eq!(script.batches[0].statements.len(), 2);
            let Statement::Transaction(transaction) = &script.batches[0].statements[0] else {
                panic!("expected transaction");
            };
            assert_eq!(transaction.name.as_ref().unwrap().text, "tx");
            assert!(transaction.mark.is_some());
            assert_eq!(&sql[transaction.span.start..transaction.span.end], prefix);
            let Statement::Specialized(trigger) = &script.batches[0].statements[1] else {
                panic!("expected trigger utility");
            };
            assert_eq!(&sql[trigger.span.start..trigger.span.end], utility);
            assert_round_trip(&sql);
        }
    }
}

#[test]
fn transaction_preserves_identifier_token_utility_boundaries() {
    for version in [
        SqlServerVersion::SqlServer2022,
        SqlServerVersion::SqlServer2025,
    ] {
        for (prefix, malformed) in [
            ("BEGIN TRAN tx WITH MARK", false),
            ("BEGIN TRAN tx WITH MARK 'description'", false),
            ("BEGIN TRAN", false),
            ("BEGIN DISTRIBUTED", true),
            ("BEGIN TRAN tx WITH MARK 123", true),
        ] {
            let sql = format!("{prefix}\nCHECKPOINT 5;");
            let (script, diagnostics) = parse(&sql, version);
            let statements: Vec<_> = script.batches[0]
                .statements
                .iter()
                .filter(|statement| !matches!(statement, Statement::Empty { .. }))
                .collect();
            assert_eq!(statements.len(), 2, "{sql}: {statements:?}");
            let prefix_span = tsql_model::Span::new(0, prefix.len()).unwrap();
            assert_eq!(statements[0].span(), prefix_span);
            if malformed {
                assert!(matches!(statements[0], Statement::Error { .. }));
                assert_eq!(diagnostics.len(), 1);
                assert_eq!(diagnostics[0].code, "PARSER_RECOVERED_ERROR");
                assert_eq!(diagnostics[0].span, Some(prefix_span));
            } else {
                assert_eq!(diagnostics, []);
                let Statement::Transaction(transaction) = statements[0] else {
                    panic!("expected transaction");
                };
                assert_eq!(transaction.action, TransactionAction::Begin);
                assert!(!transaction.distributed);
                assert_eq!(transaction.mark.is_some(), prefix.contains("MARK"));
                assert_round_trip(&sql);
            }
            let Statement::Specialized(checkpoint) = statements[1] else {
                panic!("expected following CHECKPOINT");
            };
            assert_eq!(checkpoint.kind(), tsql_model::SpecializedKind::System);
            assert_eq!(
                &sql[checkpoint.span.start..checkpoint.span.end],
                "CHECKPOINT 5;"
            );
            let tsql_model::SpecializedBody::Tokens { tokens, .. } = &checkpoint.body else {
                panic!("expected opaque tokens");
            };
            assert_eq!(
                tokens
                    .iter()
                    .map(|token| token.text.as_str())
                    .collect::<Vec<_>>(),
                ["CHECKPOINT", "5"]
            );
        }
    }
}

#[test]
fn bare_system_utilities_after_transactions_are_following_statements() {
    for version in [
        SqlServerVersion::SqlServer2022,
        SqlServerVersion::SqlServer2025,
    ] {
        for prefix in [
            "BEGIN TRAN",
            "BEGIN TRAN tx",
            "BEGIN TRAN tx WITH MARK",
            "BEGIN TRAN tx WITH MARK 'd'",
            "BEGIN DISTRIBUTED TRAN",
            "BEGIN DISTRIBUTED TRAN tx",
            "BEGIN DISTRIBUTED TRAN tx WITH MARK 'd'",
            "COMMIT TRAN",
            "ROLLBACK TRAN tx",
            "SAVE TRAN sp",
        ] {
            for utility in ["CHECKPOINT;", "RECONFIGURE;", "SHUTDOWN;"] {
                let sql = format!("{prefix}\n{utility}");
                let (script, diagnostics) = parse(&sql, version);
                assert_eq!(diagnostics, [], "{sql}: {diagnostics:?}");
                let statements = &script.batches[0].statements;
                assert_eq!(statements.len(), 2, "{sql}: {statements:?}");
                assert_eq!(
                    statements[0].span(),
                    tsql_model::Span::new(0, prefix.len()).unwrap(),
                    "{sql}"
                );
                let Statement::Specialized(system) = &statements[1] else {
                    panic!("{sql}: expected a system utility");
                };
                assert_eq!(system.kind(), tsql_model::SpecializedKind::System);
                assert_eq!(&sql[system.span.start..system.span.end], utility);
            }
        }
    }
}

#[test]
fn transaction_names_exclude_reserved_words_and_follow_scriptdom_boundaries() {
    for version in [
        SqlServerVersion::SqlServer2022,
        SqlServerVersion::SqlServer2025,
    ] {
        for word in [
            "name", "status", "mark", "source", "level", "action", "local", "[from]", "[tran]",
        ] {
            let sql = format!("BEGIN TRAN {word};\nSELECT 1;");
            let (script, diagnostics) = parse(&sql, version);
            assert_eq!(diagnostics, [], "{sql}");
            let Statement::Transaction(transaction) = &script.batches[0].statements[0] else {
                panic!("{sql}: expected transaction");
            };
            assert_eq!(transaction.name.as_ref().unwrap().text, word, "{sql}");
        }
        for word in [
            "from",
            "table",
            "tran",
            "trigger",
            "distributed",
            "user",
            "order",
            "key",
            "public",
        ] {
            let sql = format!("BEGIN TRAN {word};\nSELECT 1;");
            let (script, diagnostics) = parse(&sql, version);
            assert_eq!(diagnostics.len(), 1, "{sql}: {diagnostics:?}");
            let Statement::Transaction(transaction) = &script.batches[0].statements[0] else {
                panic!("{sql}: expected a recovered transaction");
            };
            assert!(transaction.name.is_none(), "{sql}");
            assert_eq!(
                diagnostics[0].span.map(|span| span.start),
                Some(11),
                "{sql}"
            );
            assert!(script.batches[0]
                .statements
                .iter()
                .any(|statement| matches!(statement, Statement::Select(_))));
        }

        // THROW is nonreserved: it is the name of a bare BEGIN TRAN, and ends a
        // named one.
        let (script, diagnostics) = parse("BEGIN TRAN\nTHROW 50000, 'x', 1;", version);
        assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
        assert!(matches!(
            &script.batches[0].statements[0],
            Statement::Transaction(transaction) if transaction.name.as_ref().is_some_and(|name| name.text == "THROW")
        ));
        let (script, diagnostics) = parse("BEGIN TRAN t\nTHROW 50000, 'x', 1;", version);
        assert_eq!(diagnostics, []);
        assert!(matches!(
            &script.batches[0].statements[1],
            Statement::Throw(_)
        ));
    }
}

#[test]
fn bare_commit_rollback_and_save_do_not_take_names() {
    for version in [
        SqlServerVersion::SqlServer2022,
        SqlServerVersion::SqlServer2025,
    ] {
        for sql in ["COMMIT t1;\nSELECT 1;", "ROLLBACK @t1;\nSELECT 1;"] {
            let (script, diagnostics) = parse(sql, version);
            assert_eq!(diagnostics.len(), 1, "{sql}: {diagnostics:?}");
            let Statement::Transaction(transaction) = &script.batches[0].statements[0] else {
                panic!("{sql}: expected transaction");
            };
            assert!(transaction.name.is_none(), "{sql}");
        }
        for sql in [
            "COMMIT TRAN t1;",
            "COMMIT TRANSACTION @t1;",
            "ROLLBACK TRAN t1;",
            "ROLLBACK TRANSACTION @t1;",
            "COMMIT WORK;",
            "SAVE TRAN sp1;",
            "SAVE TRANSACTION @sp1;",
        ] {
            let (script, diagnostics) = parse(sql, version);
            assert_eq!(diagnostics, [], "{sql}");
            assert!(matches!(
                &script.batches[0].statements[0],
                Statement::Transaction(_)
            ));
            assert_round_trip(sql);
        }
    }
}

#[test]
fn transaction_without_semicolon_preserves_statement_and_go_boundaries() {
    for version in [
        SqlServerVersion::SqlServer2022,
        SqlServerVersion::SqlServer2025,
    ] {
        for prefix in [
            "BEGIN TRAN",
            "BEGIN TRAN tx WITH MARK",
            "BEGIN DISTRIBUTED TRAN",
        ] {
            for suffix in ["\nSELECT 1;", "\nGO\nSELECT 1;"] {
                let sql = format!("{prefix}{suffix}");
                let (script, diagnostics) = parse(&sql, version);
                assert_eq!(diagnostics, [], "{sql}: {diagnostics:?}");
                assert!(
                    matches!(&script.batches[0].statements[0], Statement::Transaction(transaction) if transaction.span.end == prefix.len()),
                    "{sql}"
                );
                assert!(
                    script
                        .batches
                        .iter()
                        .flat_map(|batch| &batch.statements)
                        .any(|statement| matches!(statement, Statement::Select(_))),
                    "{sql}"
                );
                if suffix.contains("GO") {
                    assert!(script.batches[0].separator.is_some(), "{sql}");
                }
            }
        }
    }
}

#[test]
fn transaction_marks_participate_in_visitors_and_fingerprints() {
    #[derive(Default)]
    struct Literals(Vec<String>);
    impl AstVisitor for Literals {
        fn visit_literal(&mut self, literal: &tsql_model::Literal) {
            self.0.push(literal.text.clone());
        }
    }

    let (marked, diagnostics) = parse(
        "BEGIN TRAN tx WITH MARK N'한글'",
        SqlServerVersion::SqlServer2025,
    );
    assert_eq!(diagnostics, []);
    let mut visitor = Literals::default();
    walk_script(&mut visitor, &marked);
    assert_eq!(visitor.0, ["N'한글'"]);
    let (plain, _) = parse("BEGIN TRAN tx", SqlServerVersion::SqlServer2025);
    let (distributed, _) = parse("BEGIN DISTRIBUTED TRAN tx", SqlServerVersion::SqlServer2025);
    assert_ne!(
        without_spans(&marked.batches[0].statements[0]),
        without_spans(&plain.batches[0].statements[0])
    );
    assert_ne!(
        without_spans(&distributed.batches[0].statements[0]),
        without_spans(&plain.batches[0].statements[0])
    );
}

#[test]
fn malformed_transaction_inside_block_preserves_end() {
    for version in [
        SqlServerVersion::SqlServer2022,
        SqlServerVersion::SqlServer2025,
    ] {
        let sql = "BEGIN BEGIN TRAN tx WITH END\nSELECT 1";
        let (script, diagnostics) = parse(sql, version);
        assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
        assert_eq!(diagnostics[0].span, tsql_model::Span::new(6, 24));
        assert!(
            matches!(&script.batches[0].statements[0], Statement::Block(block) if matches!(block.statements[0], Statement::Error { .. }))
        );
        assert!(matches!(
            &script.batches[0].statements[1],
            Statement::Select(_)
        ));
    }
}

#[test]
fn parses_stored_dynamic_and_insert_execute_forms() {
    let sql = "EXECUTE @status = dbo.proc @id = 7, @answer = @answer OUTPUT; \
               EXEC ('SELECT ' + CAST(@column AS nvarchar(128)) + ' FROM dbo.t'); \
               INSERT dbo.audit(id, note) EXECUTE dbo.capture @id, @note = 'x';";
    let (script, diagnostics) = parse(sql, SqlServerVersion::SqlServer2025);
    assert_eq!(diagnostics, [], "{diagnostics:?}");
    let Statement::Execute(statement) = &script.batches[0].statements[0] else {
        panic!("expected EXECUTE");
    };
    assert_eq!(
        statement
            .return_status
            .as_ref()
            .map(|status| status.text.as_str()),
        Some("@status")
    );
    assert!(matches!(
        statement.source.target,
        ExecuteTarget::Procedure(_)
    ));
    let Statement::Execute(dynamic) = &script.batches[0].statements[2] else {
        panic!("expected dynamic EXECUTE");
    };
    assert!(matches!(dynamic.source.target, ExecuteTarget::Dynamic(_)));
    assert!(matches!(
        &script.batches[0].statements[4],
        Statement::Insert(statement)
            if matches!(statement.source, tsql_model::InsertSource::Execute(_))
    ));
}

#[test]
fn parses_shared_execute_at_linked_server_and_round_trips() {
    let sql = "EXECUTE (@statement) AT ReportingServer; \
               INSERT dbo.remote_rows EXECUTE ('SELECT 1') AT Linked01;";
    let (script, diagnostics) = parse(sql, SqlServerVersion::SqlServer2022);
    assert_eq!(diagnostics, [], "{diagnostics:?}");
    assert!(script.batches[0].statements.iter().any(|statement| {
        matches!(
            statement,
            Statement::Execute(statement)
                if statement
                    .source
                    .at_server
                    .as_ref()
                    .is_some_and(|name| name.parts[0].text == "ReportingServer")
        )
    }));
    assert_round_trip(sql);
}

#[derive(Default)]
struct ProceduralVisitor {
    statements: usize,
    blocks: usize,
    executes: usize,
    execute_sources: usize,
    declarations: usize,
    cursors: usize,
}

impl AstVisitor for ProceduralVisitor {
    fn visit_statement(&mut self, _statement: &Statement) {
        self.statements += 1;
    }

    fn visit_block_statement(&mut self, _statement: &tsql_model::BlockStatement) {
        self.blocks += 1;
    }

    fn visit_execute_statement(&mut self, _statement: &tsql_model::ExecuteStatement) {
        self.executes += 1;
    }

    fn visit_execute_source(&mut self, _source: &tsql_model::ExecuteSource) {
        self.execute_sources += 1;
    }

    fn visit_declaration(&mut self, _declaration: &Declaration) {
        self.declarations += 1;
    }

    fn visit_cursor_statement(&mut self, _statement: &CursorStatement) {
        self.cursors += 1;
    }
}

#[test]
fn visitor_dispatches_nested_procedural_surfaces() {
    let (script, diagnostics) = parse(
        "BEGIN DECLARE @c int = 1; IF @c = 1 EXEC dbo.p @c; OPEN cursor_1; END",
        SqlServerVersion::SqlServer2025,
    );
    assert_eq!(diagnostics, []);
    let mut visitor = ProceduralVisitor::default();
    walk_script(&mut visitor, &script);
    assert_eq!(visitor.blocks, 1);
    assert_eq!(visitor.declarations, 1);
    assert_eq!(visitor.executes, 1);
    assert_eq!(visitor.execute_sources, 1);
    assert_eq!(visitor.cursors, 1);
    assert!(visitor.statements >= 6);
}

#[test]
fn procedural_round_trips_are_semantically_stable() {
    for sql in [
        "DECLARE @i int = 1; SET @i += 2; SELECT @i = id FROM dbo.t;",
        "IF @i = 1 BEGIN PRINT 'yes'; RETURN; END ELSE WHILE @i < 3 SET @i += 1;",
        "BEGIN TRY EXEC @status = dbo.p @id = 1, @out = @out OUTPUT; END TRY BEGIN CATCH THROW; END CATCH",
        "BEGIN TRANSACTION tx; SAVE TRANSACTION point_1; ROLLBACK TRANSACTION tx;",
        "WAITFOR TIME '12:00:00'; target: GOTO target;",
        "DECLARE c CURSOR GLOBAL SCROLL FOR SELECT id FROM dbo.t; OPEN c; FETCH ABSOLUTE 2 FROM c INTO @id; CLOSE c; DEALLOCATE c;",
        "EXECUTE ('SELECT 1'); INSERT dbo.t(id) EXEC dbo.load @id = 1;",
        "EXECUTE (@statement) AT ReportingServer;",
    ] {
        assert_round_trip(sql);
    }
}

#[test]
fn malformed_procedural_clauses_diagnose_and_recover() {
    for sql in [
        "DECLARE",
        "DECLARE @x",
        "IF SELECT 1",
        "WHILE",
        "BEGIN SELECT 1",
        "THROW 50001, 'missing state'",
        "RAISERROR ('message', 16)",
        "BEGIN TRY SELECT 1; END TRY",
        "FETCH ABSOLUTE FROM c",
    ] {
        let (_, diagnostics) = parse(sql, SqlServerVersion::SqlServer2025);
        assert!(!diagnostics.is_empty(), "{sql}");
    }
}

#[test]
fn session_set_support_and_waitfor_receive_are_explicit() {
    let (script, diagnostics) = parse("SET ANSI_NULLS ON", SqlServerVersion::SqlServer2025);
    assert_eq!(diagnostics, []);
    assert!(matches!(
        script.batches[0].statements[0],
        tsql_model::Statement::Specialized(_)
    ));

    let dialect = Dialect::sql_server(SqlServerVersion::SqlServer2025);
    let source = Source::new("unsupported", "unsupported.sql", "WAITFOR (RECEIVE 1)");
    let lexed = TsqlLexer.lex(&source, &dialect).expect("source lexes");
    let error = HandwrittenParser
        .parse(&source, &dialect, lexed)
        .expect_err("WAITFOR RECEIVE remains explicitly unsupported");
    assert!(matches!(error, tsql_api::EngineError::Unsupported(_)));
}

#[test]
fn comments_trivia_and_go_preserve_block_spans() {
    let sql = "/* lead */ DECLARE @x int = 1;\r\nGO 2\r\nBEGIN\r\n  -- body\r\n  PRINT @x;\r\nEND";
    let (script, diagnostics) = parse(sql, SqlServerVersion::SqlServer2022);
    assert_eq!(diagnostics, []);
    assert_eq!(script.batches.len(), 2);
    assert_eq!(
        script.batches[0]
            .separator
            .as_ref()
            .and_then(|go| go.repeat_count),
        Some(2)
    );
    let Statement::Block(block) = &script.batches[1].statements[0] else {
        panic!("expected block");
    };
    assert_eq!(
        &sql[block.span.start..block.span.end],
        "BEGIN\r\n  -- body\r\n  PRINT @x;\r\nEND"
    );
}

#[test]
fn conversation_timer_acceptance_in_both_profiles() {
    for version in [
        SqlServerVersion::SqlServer2022,
        SqlServerVersion::SqlServer2025,
    ] {
        let (_, diagnostics) = parse(
            "BEGIN CONVERSATION TIMER (@h) TIMEOUT = 30; SELECT 1;",
            version,
        );
        assert_eq!(diagnostics, [], "{version:?}");
    }
}

#[test]
fn conversation_timer_recovery_preserves_following_select() {
    for version in [
        SqlServerVersion::SqlServer2022,
        SqlServerVersion::SqlServer2025,
    ] {
        let (script, diagnostics) =
            parse("BEGIN CONVERSATION TIMER (@h) TIMEOUT = SELECT 1;", version);
        assert_ne!(diagnostics, []);
        assert!(matches!(
            script.batches[0].statements[0],
            Statement::Error { .. }
        ));
        assert!(matches!(
            script.batches[0].statements[1],
            Statement::Select(_)
        ));
    }
}

#[test]
fn conversation_timer_independent_conformance_fixture() {
    // Independent oracle: Microsoft Learn's two-minute timer example, with
    // whitespace normalized. ScriptDom TSql160.g:25660-25675 independently
    // establishes expression operands; this fixture claims only its simple form.
    // https://learn.microsoft.com/en-us/sql/t-sql/statements/begin-conversation-timer-transact-sql
    // https://github.com/microsoft/SqlScriptDOM/blob/main/SqlScriptDom/Parser/TSql/TSql160.g#L25660-L25675
    let sql = "BEGIN CONVERSATION TIMER (@dialog_handle) TIMEOUT = 120";
    let expected = serde_json::json!({
        "kind": "begin_conversation_timer",
        "handle": {
            "kind": "variable", "text": "@dialog_handle",
            "span": {"start": 26, "end": 40}
        },
        "timeout": {
            "kind": "literal", "literal_kind": "Number", "text": "120",
            "span": {"start": 52, "end": 55}
        },
        "span": {"start": 0, "end": 55}
    });
    for version in [
        SqlServerVersion::SqlServer2022,
        SqlServerVersion::SqlServer2025,
    ] {
        let (script, diagnostics) = parse(sql, version);
        assert_eq!(diagnostics, []);
        let statement = &script.batches[0].statements[0];
        let Statement::BeginConversationTimer(timer) = statement else {
            panic!("expected typed timer, not a generic block");
        };
        assert_eq!(timer.span, Span::new(0, 55).unwrap());
        assert_eq!(statement.span(), timer.span);
        assert_eq!(
            timer.handle,
            Expression::Variable {
                text: "@dialog_handle".to_owned(),
                span: Span::new(26, 40).unwrap()
            }
        );
        assert_eq!(
            timer.timeout,
            Expression::Literal(Literal {
                kind: LiteralKind::Number,
                text: "120".to_owned(),
                span: Span::new(52, 55).unwrap()
            })
        );
        assert_eq!(
            serde_json::to_value(StatementFingerprint::from(statement)).unwrap(),
            expected
        );
        assert_eq!(
            HandwrittenGenerator
                .generate(&script, &Dialect::sql_server(version))
                .unwrap(),
            sql
        );
    }
}

#[derive(Default)]
struct TimerVisitor {
    timers: usize,
    operands: Vec<Expression>,
}
impl AstVisitor for TimerVisitor {
    fn visit_begin_conversation_timer_statement(
        &mut self,
        _statement: &tsql_model::BeginConversationTimerStatement,
    ) {
        self.timers += 1;
    }

    fn visit_expression(&mut self, expression: &Expression) {
        self.operands.push(expression.clone());
    }
}

#[test]
fn conversation_timer_operands_spans_generation_and_traversal() {
    for version in [
        SqlServerVersion::SqlServer2022,
        SqlServerVersion::SqlServer2025,
    ] {
        for (handle, timeout) in [
            ("@h", "0"),
            ("@dialog", "@seconds"),
            ("'01234567-89ab-cdef-0123-456789abcdef'", "120"),
            (
                "N'not a runtime type check''s responsibility'",
                "999999999999999999999999",
            ),
            ("@名", "@秒"),
            ("1", "- 5"),
            ("@a + @b", "1 + 1"),
            ("NEWID()", "ABS(@t)"),
            ("NULL", "NULL"),
            ("@h", "CASE WHEN @t > 0 THEN 1 ELSE 2 END"),
            ("(@h)", "(SELECT 1)"),
        ] {
            let sql =
                format!("/* timer */ begin conversation timer ( {handle} ) timeout = {timeout};");
            let (script, diagnostics) = parse(&sql, version);
            assert_eq!(diagnostics, [], "{sql}");
            let Statement::BeginConversationTimer(timer) = &script.batches[0].statements[0] else {
                panic!("expected timer");
            };
            assert_eq!(
                &sql[timer.handle.span().start..timer.handle.span().end],
                handle
            );
            assert_eq!(
                &sql[timer.timeout.span().start..timer.timeout.span().end],
                timeout
            );
            assert_eq!(
                &sql[timer.span.start..timer.span.end],
                &sql[12..sql.len() - 1]
            );
            let mut visitor = TimerVisitor::default();
            walk_script(&mut visitor, &script);
            assert_eq!(visitor.timers, 1);
            assert!(visitor.operands.contains(&timer.handle));
            assert!(visitor.operands.contains(&timer.timeout));
            let fingerprint = StatementFingerprint::from(&script.batches[0].statements[0]);
            let mut changed = script.clone();
            let Statement::BeginConversationTimer(changed_timer) =
                &mut changed.batches[0].statements[0]
            else {
                unreachable!()
            };
            changed_timer.handle = timer.timeout.clone();
            assert_ne!(
                fingerprint,
                StatementFingerprint::from(&changed.batches[0].statements[0])
            );
            changed = script.clone();
            let Statement::BeginConversationTimer(changed_timer) =
                &mut changed.batches[0].statements[0]
            else {
                unreachable!()
            };
            changed_timer.timeout = timer.handle.clone();
            assert_ne!(
                fingerprint,
                StatementFingerprint::from(&changed.batches[0].statements[0])
            );
            let generated = HandwrittenGenerator
                .generate(&script, &Dialect::sql_server(version))
                .unwrap();
            assert_eq!(
                generated,
                format!("BEGIN CONVERSATION TIMER ({handle}) TIMEOUT = {timeout};")
            );
            let (reparsed, diagnostics) = parse(&generated, version);
            assert_eq!(diagnostics, []);
            assert_eq!(
                without_spans(&script.batches[0].statements[0]),
                without_spans(&reparsed.batches[0].statements[0])
            );
            assert_eq!(
                HandwrittenGenerator
                    .generate(&reparsed, &Dialect::sql_server(version))
                    .unwrap(),
                generated
            );
        }
    }
}

const MALFORMED_CONVERSATION_TIMERS: &[&str] = &[
    "BEGIN CONVERSATION",
    "BEGIN CONVERSATION (@h) TIMEOUT = 1",
    "BEGIN CONVERSATION TIMER @h) TIMEOUT = 1",
    "BEGIN CONVERSATION TIMER (@h TIMEOUT = 1",
    "BEGIN CONVERSATION TIMER () TIMEOUT = 1",
    "BEGIN CONVERSATION TIMER (@h) = 1",
    "BEGIN CONVERSATION TIMER (@h) TIMEOUT 1",
    "BEGIN CONVERSATION TIMER (@h) TIMEOUT =",
    "BEGIN CONVERSATION TIMER (@h) TIMEOUT = ,",
    "BEGIN CONVERSATION TIMER (@h) TIMEOUT = 1 junk",
    "BEGIN CONVERSATION TIMER (@h) TIMEOUT = 1 +",
    "BEGIN CONVERSATION TIMER (@h) TIMEOUT = 1, 2",
    "BEGIN CONVERSATION TIMER (@h) TIMEOUT = (",
    "BEGIN CONVERSATION TIMER (@h) TIMEOUT = ((@seconds) +",
];

#[test]
fn conversation_timer_malformed_and_unsupported_forms_recover_at_boundaries() {
    for version in [
        SqlServerVersion::SqlServer2022,
        SqlServerVersion::SqlServer2025,
    ] {
        for &malformed in MALFORMED_CONVERSATION_TIMERS {
            for separator in [" ", "; ", "\nGO\n", ";\nGO\n"] {
                let sql = format!("{malformed}{separator}SELECT 42;");
                let (script, diagnostics) = parse(&sql, version);
                assert!(!diagnostics.is_empty(), "{sql}");
                assert_eq!(
                    parse(&sql, version).1,
                    diagnostics,
                    "deterministic diagnostics"
                );
                assert!(
                    matches!(script.batches[0].statements[0], Statement::Error { .. }),
                    "{sql}"
                );
                assert!(
                    matches!(
                        script
                            .batches
                            .last()
                            .unwrap()
                            .statements
                            .iter()
                            .find(|statement| matches!(statement, Statement::Select(_))),
                        Some(Statement::Select(_))
                    ),
                    "{sql}: {script:?}"
                );
                assert_eq!(
                    script.batches.len(),
                    if separator.contains("GO") { 2 } else { 1 },
                    "{sql}"
                );
                assert!(
                    diagnostics.iter().any(|diagnostic| matches!(
                        diagnostic.code.as_str(),
                        "PARSER_EXPECTED_TOKEN" | "PARSER_EXPECTED_EXPRESSION"
                    )),
                    "{sql}"
                );
                assert!(
                    script
                        .batches
                        .iter()
                        .flat_map(|batch| &batch.statements)
                        .all(|statement| {
                            !matches!(
                                statement,
                                Statement::Block(_) | Statement::BeginConversationTimer(_)
                            )
                        }),
                    "{sql}"
                );
            }
            for terminator in ["", ";"] {
                let sql =
                    format!("IF 1 = 1 BEGIN {malformed}{terminator} END ELSE SELECT 2; SELECT 3;");
                let (script, diagnostics) = parse(&sql, version);
                assert!(!diagnostics.is_empty(), "{sql}");
                let Statement::If(branch) = &script.batches[0].statements[0] else {
                    panic!("{sql}: expected IF");
                };
                let Statement::Block(block) = &*branch.then_branch else {
                    panic!("{sql}: expected outer block");
                };
                assert!(
                    matches!(block.statements[0], Statement::Error { .. }),
                    "{sql}"
                );
                assert!(
                    matches!(branch.else_branch.as_deref(), Some(Statement::Select(_))),
                    "{sql}"
                );
                assert!(
                    script.batches[0]
                        .statements
                        .iter()
                        .any(|statement| matches!(statement, Statement::Select(_))),
                    "{sql}"
                );
                let sql = format!("IF 1 = 1 {malformed}{terminator} ELSE SELECT 2;");
                let (script, _) = parse(&sql, version);
                assert!(
                    matches!(&script.batches[0].statements[0], Statement::If(branch)
                        if matches!(&*branch.then_branch, Statement::Error { .. }) && branch.else_branch.is_some()),
                    "{sql}"
                );
            }
            let (script, diagnostics) = parse(malformed, version);
            assert!(!diagnostics.is_empty(), "{malformed}");
            assert!(matches!(
                script.batches[0].statements[0],
                Statement::Error { .. }
            ));
        }
    }
}

#[test]
fn conversation_timer_unclosed_case_preserves_following_else() {
    for version in [
        SqlServerVersion::SqlServer2022,
        SqlServerVersion::SqlServer2025,
    ] {
        let (script, diagnostics) = parse(
            "IF 1 = 1 BEGIN CONVERSATION TIMER (@h) TIMEOUT = CASE WHEN 1 = 1 THEN 1 ELSE SELECT 42;",
            version,
        );
        assert_ne!(diagnostics, []);
        assert!(
            matches!(&script.batches[0].statements[0], Statement::If(branch)
            if matches!(&*branch.then_branch, Statement::Error { .. })
                && matches!(branch.else_branch.as_deref(), Some(Statement::Select(_))))
        );
    }
}

#[test]
fn conversation_timer_begin_dispatch_regressions() {
    for version in [
        SqlServerVersion::SqlServer2022,
        SqlServerVersion::SqlServer2025,
    ] {
        let sql = "BEGIN TRAN tx; BEGIN TRANSACTION other; \
                       BEGIN SELECT 1; BEGIN CONVERSATION TIMER (@h) TIMEOUT = 1 END \
                       BEGIN conversation: SELECT 3; END \
                       BEGIN TRY BEGIN CONVERSATION TIMER (@h) TIMEOUT = @seconds; END TRY \
                       BEGIN CATCH SELECT 2; END CATCH";
        let (script, diagnostics) = parse(sql, version);
        assert_eq!(diagnostics, []);
        let statements: Vec<_> = script.batches[0]
            .statements
            .iter()
            .filter(|statement| !matches!(statement, Statement::Empty { .. }))
            .collect();
        assert!(matches!(
            statements.as_slice(),
            [
                Statement::Transaction(_),
                Statement::Transaction(_),
                Statement::Block(_),
                Statement::Block(_),
                Statement::TryCatch(_)
            ]
        ));
    }
}

#[test]
fn reviewed_batch_corpus_has_independent_framing_expectations() {
    let sql = include_str!("../../../conformance/sql/procedural-batches.sql");
    for version in [
        SqlServerVersion::SqlServer2022,
        SqlServerVersion::SqlServer2025,
    ] {
        let (script, diagnostics) = parse(sql, version);
        assert_eq!(diagnostics, []);
        assert_eq!(script.batches.len(), 2);
        let first = &script.batches[0];
        let separator = first.separator.as_ref().unwrap();
        assert_eq!(separator.repeat_count, Some(2));
        assert_eq!(separator.span, tsql_model::Span::new(59, 63).unwrap());
        assert!(matches!(first.statements[0], Statement::Declare(_)));
        assert!(matches!(first.statements[2], Statement::Block(_)));
        assert!(matches!(
            script.batches[1].statements[0],
            Statement::Print(_)
        ));
    }
}

#[test]
fn commit_delayed_durability_is_typed_and_round_trips() {
    for (sql, expected) in [
        (
            "COMMIT TRAN WITH (DELAYED_DURABILITY = ON);",
            DelayedDurability::On,
        ),
        (
            "COMMIT TRANSACTION t1 WITH (DELAYED_DURABILITY = OFF);",
            DelayedDurability::Off,
        ),
        (
            "commit tran @t with(delayed_durability=on)",
            DelayedDurability::On,
        ),
        (
            "COMMIT WITH (DELAYED_DURABILITY = OFF);",
            DelayedDurability::Off,
        ),
    ] {
        let (script, diagnostics) = parse(sql, SqlServerVersion::SqlServer2022);
        assert_eq!(diagnostics, [], "{sql}");
        let Statement::Transaction(transaction) = &script.batches[0].statements[0] else {
            panic!("{sql}: expected transaction");
        };
        assert_eq!(transaction.delayed_durability, Some(expected), "{sql}");
        assert_round_trip(sql);
    }
    for sql in [
        "COMMIT TRAN WITH (DELAYED_DURABILITY = MAYBE);",
        "COMMIT TRAN WITH (DELAYED_DURABILITY = 1);",
        "COMMIT TRAN WITH (DELAYED_DURABILITY = ON, X = 1);",
        "COMMIT TRAN WITH DELAYED_DURABILITY = ON;",
        "COMMIT TRAN WITH ();",
        "COMMIT TRAN WITH (DELAYED_DURABILITY = ON) WITH (DELAYED_DURABILITY = OFF);",
        "ROLLBACK WORK WITH (DELAYED_DURABILITY = ON);",
        "ROLLBACK TRAN WITH (DELAYED_DURABILITY = ON);",
        "SAVE TRAN sp WITH (DELAYED_DURABILITY = ON);",
        "BEGIN TRAN WITH (DELAYED_DURABILITY = ON);",
    ] {
        let (_, diagnostics) = parse(sql, SqlServerVersion::SqlServer2022);
        assert!(!diagnostics.is_empty(), "{sql} must be rejected");
    }
}
