use tsql_api::EngineError;
use tsql_model::{
    ColumnDefinition, DdlAction, DdlObject, DdlOption, DdlStatement, Expression, Identifier,
    IdentityDefinition, IndexColumn, IndexDefinition, IndexOperation, Name, Nullability,
    PeriodDefinition, Permission, PermissionAction, PermissionStatement, PermissionTarget,
    PrincipalDefinition, PrincipalKind, ProcedureParameter, ProgramDefinition, ProgramKind,
    ProgramReturn, SchemaDefinition, SchemaTransfer, SequenceDefinition, Span, Statement,
    SynonymDefinition, TableConstraint, TableConstraintKind, TableDefinition, TableElement,
    TableOperation, TriggerDefinition, TypeDefinition, ViewDefinition,
};

use super::ParserState;

const MAX_SECURABLE_CLASS_WORDS: usize = 4;

/// Classes parsed by both SQL Server 2022 and 2025 and by `ScriptDom`'s TSql160/170 parsers.
/// SQL Server also parses DATABASE SCOPED CREDENTIAL and EXTERNAL LANGUAGE, but `ScriptDom`
/// rejects them and is the reference behavior.
const SECURABLE_CLASSES: [&str; 25] = [
    "APPLICATION ROLE",
    "ASSEMBLY",
    "ASYMMETRIC KEY",
    "AVAILABILITY GROUP",
    "CERTIFICATE",
    "CONTRACT",
    "DATABASE",
    "ENDPOINT",
    "FULLTEXT CATALOG",
    "FULLTEXT STOPLIST",
    "LOGIN",
    "MESSAGE TYPE",
    "OBJECT",
    "REMOTE SERVICE BINDING",
    "ROLE",
    "ROUTE",
    "SCHEMA",
    "SEARCH PROPERTY LIST",
    "SERVER",
    "SERVER ROLE",
    "SERVICE",
    "SYMMETRIC KEY",
    "TYPE",
    "USER",
    "XML SCHEMA COLLECTION",
];

impl ParserState<'_> {
    pub(super) fn parse_ddl_statement(&mut self) -> Result<Statement, EngineError> {
        let start = self.current().span.start;
        let action = match self.advance().text.to_ascii_uppercase().as_str() {
            "CREATE" => {
                if self.take_keyword("OR").is_some() {
                    let _ = self.expect_keyword("ALTER");
                    DdlAction::Alter
                } else {
                    DdlAction::Create
                }
            }
            "ALTER" => DdlAction::Alter,
            "DROP" => DdlAction::Drop,
            _ => unreachable!("DDL dispatch guarantees an action"),
        };
        let if_exists = action == DdlAction::Drop && self.drop_if_exists_ahead();
        let object = self.parse_ddl_object(action)?;
        let mut additional_names = Vec::new();
        while action == DdlAction::Drop && self.take_punctuation(",").is_some() {
            let Some(name) = self.parse_ddl_name("DROP target") else {
                break;
            };
            additional_names.push(name);
        }
        if !matches!(action, DdlAction::Drop) && self.at_punctuation(";") {
            self.advance();
        }
        let end = self.previous_span().end.max(object.span().end);
        Ok(Statement::Ddl(DdlStatement {
            action,
            object,
            additional_names,
            if_exists,
            span: Span::new(start, end).expect("DDL tokens preserve order"),
        }))
    }

    fn parse_ddl_object(&mut self, action: DdlAction) -> Result<DdlObject, EngineError> {
        if self.take_word("SCHEMA").is_some() {
            return self.parse_schema_definition(action).map(DdlObject::Schema);
        }
        if self.take_word("TABLE").is_some() {
            return self.parse_table_definition(action).map(DdlObject::Table);
        }
        let unique = self.take_word("UNIQUE").is_some();
        let clustered = if self.take_word("CLUSTERED").is_some() {
            Some(true)
        } else if self.take_word("NONCLUSTERED").is_some() {
            Some(false)
        } else {
            None
        };
        if self.take_word("INDEX").is_some() {
            return self
                .parse_index_definition(action, unique, clustered)
                .map(DdlObject::Index);
        }
        if unique || clustered.is_some() {
            return Err(EngineError::Unsupported(
                "CREATE modifier outside an INDEX statement",
            ));
        }
        if self.take_word("VIEW").is_some() {
            return self.parse_view_definition(action).map(DdlObject::View);
        }
        if self.take_word("SYNONYM").is_some() {
            return self
                .parse_synonym_definition(action)
                .map(DdlObject::Synonym);
        }
        if self.take_word("SEQUENCE").is_some() {
            return self
                .parse_sequence_definition(action)
                .map(DdlObject::Sequence);
        }
        if self.take_word("PROC").is_some() || self.at_word("PROCEDURE") {
            if self.at_word("PROCEDURE") {
                self.advance();
            }
            return self
                .parse_program_definition(action, ProgramKind::Procedure)
                .map(DdlObject::Program);
        }
        if self.take_word("FUNCTION").is_some() {
            return self
                .parse_program_definition(action, ProgramKind::Function)
                .map(DdlObject::Program);
        }
        if self.take_word("TRIGGER").is_some() {
            return self
                .parse_trigger_definition(action)
                .map(DdlObject::Trigger);
        }
        if self.take_word("TYPE").is_some() {
            return self.parse_type_definition(action).map(DdlObject::Type);
        }
        if self.at_word("APPLICATION") && self.peek_word(1, "ROLE") {
            self.advance();
            self.advance();
            return self
                .parse_principal_definition(action, PrincipalKind::ApplicationRole)
                .map(DdlObject::Principal);
        }
        for (word, kind) in [
            ("ROLE", PrincipalKind::Role),
            ("USER", PrincipalKind::User),
            ("LOGIN", PrincipalKind::Login),
            ("CERTIFICATE", PrincipalKind::Certificate),
            ("KEY", PrincipalKind::SymmetricKey),
        ] {
            if self.take_word(word).is_some() {
                return self
                    .parse_principal_definition(action, kind)
                    .map(DdlObject::Principal);
            }
        }
        if self.at_word("SYMMETRIC") && self.peek_word(1, "KEY") {
            self.advance();
            self.advance();
            return self
                .parse_principal_definition(action, PrincipalKind::SymmetricKey)
                .map(DdlObject::Principal);
        }
        if self.at_word("ASYMMETRIC") && self.peek_word(1, "KEY") {
            self.advance();
            self.advance();
            return self
                .parse_principal_definition(action, PrincipalKind::AsymmetricKey)
                .map(DdlObject::Principal);
        }
        Err(EngineError::Unsupported("DDL object syntax"))
    }

    #[allow(clippy::unnecessary_wraps)]
    fn parse_schema_definition(
        &mut self,
        action: DdlAction,
    ) -> Result<SchemaDefinition, EngineError> {
        let Some(name) = self.parse_ddl_name("schema name") else {
            return Ok(SchemaDefinition {
                name: self.missing_name(),
                authorization: None,
                transfer: None,
                span: self.current().span,
            });
        };
        let authorization = if self.take_keyword("AUTHORIZATION").is_some() {
            self.parse_ddl_name("schema authorization")
        } else {
            None
        };
        if action == DdlAction::Drop {
            if let Some(authorization) = &authorization {
                self.error(
                    super::EXPECTED_TOKEN,
                    "DROP SCHEMA does not accept AUTHORIZATION".to_owned(),
                    authorization.span,
                );
            }
            return Ok(SchemaDefinition {
                span: self.previous_span().span_between(name.span.start),
                name,
                authorization: None,
                transfer: None,
            });
        }
        let transfer = if action == DdlAction::Alter && self.take_word("TRANSFER").is_some() {
            let class = self.take_schema_transfer_class();
            if class.is_none()
                && (self.at_word("TABLE") || self.at_word("VIEW"))
                && !self.peek_punctuation(1, ".")
            {
                self.expected_token(
                    "OBJECT::, TYPE:: or XML SCHEMA COLLECTION::",
                    self.current().span,
                );
                self.advance();
                self.take_operator("::");
            }
            let target = self
                .parse_ddl_name("ALTER SCHEMA transfer target")
                .unwrap_or_else(|| self.missing_name());
            Some(SchemaTransfer {
                span: Span::new(
                    class
                        .as_ref()
                        .map_or(target.span.start, |class| class.span.start),
                    target.span.end,
                )
                .expect("schema transfer tokens preserve order"),
                class,
                target,
            })
        } else {
            None
        };
        if action == DdlAction::Alter && transfer.is_none() {
            self.expected_token("TRANSFER", self.current().span);
        }
        Ok(SchemaDefinition {
            span: span_from(
                name.span,
                transfer
                    .as_ref()
                    .map(|value| value.span)
                    .or_else(|| authorization.as_ref().map(|value| value.span)),
            ),
            name,
            authorization,
            transfer,
        })
    }

    /// Parses the optional `OBJECT::`, `TYPE::`, or `XML SCHEMA COLLECTION::`
    /// securable class of `ALTER SCHEMA ... TRANSFER`.
    fn take_schema_transfer_class(&mut self) -> Option<Identifier> {
        let words =
            if (self.at_word("OBJECT") || self.at_word("TYPE")) && self.peek_operator(1, "::") {
                1
            } else if self.at_word("XML")
                && self.peek_word(1, "SCHEMA")
                && self.peek_word(2, "COLLECTION")
                && self.peek_operator(3, "::")
            {
                3
            } else {
                return None;
            };
        let first = self.advance();
        let mut text = first.text;
        let mut end = first.span.end;
        for _ in 1..words {
            let word = self.advance();
            text.push(' ');
            text.push_str(&word.text);
            end = word.span.end;
        }
        self.advance();
        Some(Identifier {
            text,
            span: Span::new(first.span.start, end).expect("class words preserve order"),
        })
    }

    fn parse_table_definition(
        &mut self,
        action: DdlAction,
    ) -> Result<TableDefinition, EngineError> {
        let Some(name) = self.parse_ddl_name("table name") else {
            return Ok(TableDefinition {
                name: self.missing_name(),
                elements: Vec::new(),
                operations: Vec::new(),
                options: Vec::new(),
                span: self.current().span,
            });
        };
        let mut elements = Vec::new();
        let mut operations = Vec::new();
        let mut options = Vec::new();
        if action == DdlAction::Create && self.take_punctuation("(").is_some() {
            while !self.at_punctuation(")") && !self.at_end() {
                match self.parse_table_element()? {
                    Some(element) => elements.push(element),
                    None => {
                        self.synchronize_parenthesized_item();
                    }
                }
                if self.take_punctuation(",").is_none() {
                    break;
                }
            }
            let _ = self.expect_punctuation(")");
            options = self.parse_storage_options()?;
        } else if action == DdlAction::Alter {
            operations = self.parse_table_operations()?;
        }
        if action == DdlAction::Create && elements.is_empty() {
            self.expected_token("table element", self.current().span);
        }
        let end = operations
            .last()
            .map_or_else(
                || {
                    options
                        .last()
                        .map_or(name.span.end, |option| option.span.end)
                },
                |operation| operation.span().end,
            )
            .max(
                elements
                    .last()
                    .map_or(name.span.end, |element| element.span().end),
            );
        let name_start = name.span.start;
        Ok(TableDefinition {
            name,
            elements,
            operations,
            options,
            span: Span::new(
                self.tokens
                    .get(self.position.saturating_sub(1))
                    .map_or(name_start, |_| name_start),
                end,
            )
            .expect("table tokens preserve order"),
        })
    }

    fn parse_table_operations(&mut self) -> Result<Vec<TableOperation>, EngineError> {
        let mut operations = Vec::new();
        loop {
            let start = self.current().span.start;
            if self.take_keyword("ADD").is_some() {
                let mut elements = Vec::new();
                let parenthesized = self.take_punctuation("(").is_some();
                loop {
                    if !elements.is_empty()
                        && (self.at_keyword("ADD")
                            || self.at_keyword("ALTER")
                            || self.at_keyword("DROP")
                            || self.at_keyword("WITH"))
                    {
                        break;
                    }
                    if let Some(element) = self.parse_table_element()? {
                        elements.push(element);
                    } else {
                        self.synchronize_parenthesized_item();
                        break;
                    }
                    if self.take_punctuation(",").is_none() {
                        break;
                    }
                }
                if parenthesized {
                    let _ = self.expect_punctuation(")");
                }
                operations.push(TableOperation::Add(elements));
            } else if self.take_keyword("ALTER").is_some() {
                let _ = self.expect_keyword("COLUMN");
                if let Some(column) = self.parse_column_definition()? {
                    operations.push(TableOperation::AlterColumn(column));
                }
            } else if self.take_keyword("DROP").is_some() {
                if self.take_keyword("COLUMN").is_some() {
                    let columns = self.parse_name_list("column", ",")?;
                    operations.push(TableOperation::DropColumn {
                        span: Span::new(start, self.previous_span().end)
                            .expect("DROP COLUMN tokens preserve order"),
                        columns,
                    });
                } else if self.take_keyword("CONSTRAINT").is_some() {
                    let constraints = self.parse_name_list("constraint", ",")?;
                    operations.push(TableOperation::DropConstraint {
                        span: Span::new(start, self.previous_span().end)
                            .expect("DROP CONSTRAINT tokens preserve order"),
                        constraints,
                    });
                } else {
                    return Err(EngineError::Unsupported(
                        "ALTER TABLE DROP syntax other than COLUMN or CONSTRAINT",
                    ));
                }
            } else if self.at_keyword("WITH") {
                self.advance();
                let check = if self.take_keyword("CHECK").is_some() {
                    true
                } else {
                    let _ = self.expect_keyword("NOCHECK");
                    false
                };
                if self.take_keyword("CHECK").is_some() {
                    let _ = self.expect_keyword("CONSTRAINT");
                }
                let constraint = self.parse_ddl_name("constraint name");
                operations.push(TableOperation::WithCheck {
                    constraint,
                    check,
                    span: Span::new(start, self.previous_span().end)
                        .expect("constraint checking tokens preserve order"),
                });
            } else {
                break;
            }
            if self.take_punctuation(",").is_none() {
                break;
            }
        }
        if operations.is_empty() {
            return Err(EngineError::Unsupported("ALTER TABLE operation syntax"));
        }
        Ok(operations)
    }

    fn parse_table_element(&mut self) -> Result<Option<TableElement>, EngineError> {
        let start = self.current().span.start;
        if self.at_keyword("PERIOD") {
            return self.parse_period_definition().map(|value| {
                Some(TableElement::Period(PeriodDefinition {
                    span: value.span,
                    ..value
                }))
            });
        }
        let constraint = self.parse_table_constraint(false)?;
        if let Some(constraint) = constraint {
            return Ok(Some(TableElement::Constraint(constraint)));
        }
        let Some(column) = self.parse_column_definition()? else {
            self.error(
                super::EXPECTED_TOKEN,
                "expected table column or constraint".to_owned(),
                Span::new(start, self.current().span.end)
                    .expect("table element offsets preserve order"),
            );
            return Ok(None);
        };
        Ok(Some(TableElement::Column(column)))
    }

    #[allow(clippy::unnecessary_wraps)]
    fn parse_period_definition(&mut self) -> Result<PeriodDefinition, EngineError> {
        let start = self.advance().span.start;
        let _ = self.expect_keyword("FOR");
        let _ = self.expect_keyword("SYSTEM_TIME");
        let _ = self.expect_punctuation("(");
        let start_column = self
            .take_identifier()
            .unwrap_or_else(|| self.missing_identifier());
        let _ = self.expect_punctuation(",");
        let end_column = self
            .take_identifier()
            .unwrap_or_else(|| self.missing_identifier());
        let end = self
            .expect_punctuation(")")
            .map_or(end_column.span.end, |token| token.span.end);
        Ok(PeriodDefinition {
            name: Identifier {
                text: "SYSTEM_TIME".to_owned(),
                span: Span::new(start, start + "PERIOD".len())
                    .expect("period keyword span is valid"),
            },
            start: start_column,
            end: end_column,
            span: Span::new(start, end).expect("period tokens preserve order"),
        })
    }

    #[allow(clippy::too_many_lines)]
    pub(super) fn parse_column_definition(
        &mut self,
    ) -> Result<Option<ColumnDefinition>, EngineError> {
        let Some(name) = self.take_identifier() else {
            return Ok(None);
        };
        let mut computed = None;
        let mut data_type = None;
        if self.take_keyword("AS").is_some() {
            computed = self.parse_scalar_expression(0)?.map(Box::new);
            if computed.is_none() {
                self.expected_token("computed column expression", self.current().span);
            }
        } else {
            data_type = Some(self.parse_data_type()?);
        }
        let mut nullability = None;
        let mut identity = None;
        let mut collation = None;
        let mut constraints = Vec::new();
        let mut options = Vec::new();
        loop {
            if self.at_keyword("COLLATE") {
                self.advance();
                collation = self.parse_ddl_name("column collation");
            } else if self.at_keyword("IDENTITY") {
                identity = Some(self.parse_identity()?);
            } else if self.take_keyword("NULL").is_some() {
                nullability = Some(Nullability::Null);
            } else if self.take_keyword("NOT").is_some() && self.take_keyword("NULL").is_some() {
                nullability = Some(Nullability::NotNull);
            } else if self.take_word("ROWGUIDCOL").is_some() {
                options.push(self.option_from_previous("ROWGUIDCOL")?);
            } else if self.take_word("SPARSE").is_some() {
                options.push(self.option_from_previous("SPARSE")?);
            } else if self.take_word("PERSISTED").is_some() {
                options.push(self.option_from_previous("PERSISTED")?);
            } else if self.at_word("PATH") {
                let start = self.current().span.start;
                let word = self.advance();
                let value = self.parse_scalar_expression(0)?;
                options.push(DdlOption {
                    words: vec![Identifier {
                        text: word.text,
                        span: word.span,
                    }],
                    value,
                    enabled: None,
                    preceded_by_comma: false,
                    parenthesized: false,
                    nested: Vec::new(),
                    span: Span::new(start, self.previous_span().end)
                        .expect("column PATH tokens preserve order"),
                });
            } else if self.current().kind == tsql_model::TokenKind::StringLiteral {
                let value = self.parse_scalar_expression(0)?;
                let span = value.as_ref().expect("string expression exists").span();
                options.push(DdlOption {
                    words: vec![Identifier {
                        text: "PATH".to_owned(),
                        span: Span::empty(span.start),
                    }],
                    value,
                    enabled: None,
                    preceded_by_comma: false,
                    parenthesized: false,
                    nested: Vec::new(),
                    span,
                });
            } else if self.at_keyword("AS") && self.peek_word(1, "JSON") {
                let start = self.advance().span.start;
                let json = self.advance();
                options.push(DdlOption {
                    words: vec![
                        Identifier {
                            text: "AS".to_owned(),
                            span: Span::new(start, json.span.start).unwrap_or(json.span),
                        },
                        Identifier {
                            text: json.text,
                            span: json.span,
                        },
                    ],
                    value: None,
                    enabled: None,
                    preceded_by_comma: false,
                    parenthesized: false,
                    nested: Vec::new(),
                    span: Span::new(start, json.span.end).expect("AS JSON tokens preserve order"),
                });
            } else if self.at_word("GENERATED") {
                let start = self.current().span.start;
                let mut words = Vec::new();
                while let Some(word) = self.take_identifier_or_ddl_keyword() {
                    let terminal = ["START", "END", "HIDDEN"]
                        .iter()
                        .any(|value| word.text.eq_ignore_ascii_case(value));
                    words.push(word);
                    if terminal {
                        break;
                    }
                }
                options.push(DdlOption {
                    words,
                    value: None,
                    enabled: None,
                    preceded_by_comma: false,
                    parenthesized: false,
                    nested: Vec::new(),
                    span: Span::new(start, self.previous_span().end)
                        .expect("temporal column tokens preserve order"),
                });
            } else if self.at_keyword("CONSTRAINT")
                || self.at_keyword("PRIMARY")
                || self.at_keyword("UNIQUE")
                || self.at_keyword("FOREIGN")
                || self.at_keyword("CHECK")
                || self.at_keyword("DEFAULT")
                || self.at_keyword("REFERENCES")
            {
                if let Some(constraint) = self.parse_table_constraint(true)? {
                    constraints.push(constraint);
                } else {
                    break;
                }
            } else {
                break;
            }
        }
        let end = options.last().map_or_else(
            || {
                constraints.last().map_or_else(
                    || {
                        identity.as_ref().map_or_else(
                            || {
                                collation.as_ref().map_or_else(
                                    || {
                                        nullability.map_or_else(
                                            || {
                                                data_type.as_ref().map_or_else(
                                                    || {
                                                        computed
                                                            .as_deref()
                                                            .map_or(name.span.end, |expression| {
                                                                expression.span().end
                                                            })
                                                    },
                                                    |value| value.span.end,
                                                )
                                            },
                                            |_| self.previous_span().end,
                                        )
                                    },
                                    |value| value.span.end,
                                )
                            },
                            |value| value.span.end,
                        )
                    },
                    |value| value.span.end,
                )
            },
            |value| value.span.end,
        );
        Ok(Some(ColumnDefinition {
            span: Span::new(name.span.start, end).expect("column tokens preserve order"),
            name,
            data_type,
            computed,
            nullability,
            identity,
            collation,
            constraints,
            options,
        }))
    }

    fn parse_identity(&mut self) -> Result<IdentityDefinition, EngineError> {
        let start = self.advance().span.start;
        let (seed, increment) = if self.take_punctuation("(").is_some() {
            let seed = self.parse_scalar_expression(0)?;
            let increment = if self.take_punctuation(",").is_some() {
                self.parse_scalar_expression(0)?
            } else {
                None
            };
            let _ = self.expect_punctuation(")");
            (seed, increment)
        } else {
            (None, None)
        };
        Ok(IdentityDefinition {
            seed,
            increment,
            span: Span::new(start, self.previous_span().end)
                .expect("IDENTITY tokens preserve order"),
        })
    }

    #[allow(clippy::too_many_lines)]
    fn parse_table_constraint(
        &mut self,
        inline: bool,
    ) -> Result<Option<TableConstraint>, EngineError> {
        let start = self.current().span.start;
        let name = if self.take_keyword("CONSTRAINT").is_some() {
            self.take_identifier()
        } else {
            None
        };
        if self.at_keyword("PRIMARY") || self.at_keyword("UNIQUE") {
            let unique = self.take_keyword("UNIQUE").is_some();
            if !unique {
                let _ = self.expect_keyword("PRIMARY");
                let _ = self.expect_keyword("KEY");
            }
            let clustered = self.parse_clustered_modifier();
            let columns = if inline {
                Vec::new()
            } else {
                self.parse_index_columns()?
            };
            let options = self.parse_parenthesized_ddl_options()?;
            let kind = if unique {
                TableConstraintKind::Unique {
                    clustered,
                    columns,
                    options,
                }
            } else {
                TableConstraintKind::PrimaryKey {
                    clustered,
                    columns,
                    options,
                }
            };
            return Ok(Some(TableConstraint {
                name,
                span: Span::new(start, self.previous_span().end)
                    .expect("key constraint tokens preserve order"),
                kind,
            }));
        }
        if self.take_keyword("FOREIGN").is_some() || self.at_keyword("REFERENCES") {
            if !self.at_keyword("REFERENCES") {
                let _ = self.expect_keyword("KEY");
            }
            let columns = if !inline && self.take_punctuation("(").is_some() {
                let columns = self.parse_identifier_list()?;
                let _ = self.expect_punctuation(")");
                columns
            } else {
                Vec::new()
            };
            let _ = self.expect_keyword("REFERENCES");
            let Some(referenced_table) = self.parse_ddl_name("referenced table") else {
                return Ok(None);
            };
            let referenced_columns = if self.take_punctuation("(").is_some() {
                let columns = self.parse_identifier_list()?;
                let _ = self.expect_punctuation(")");
                columns
            } else {
                Vec::new()
            };
            let options = self.parse_reference_options()?;
            return Ok(Some(TableConstraint {
                name,
                span: Span::new(start, self.previous_span().end)
                    .expect("foreign key tokens preserve order"),
                kind: TableConstraintKind::ForeignKey {
                    columns,
                    referenced_table,
                    referenced_columns,
                    options,
                },
            }));
        }
        if self.take_keyword("CHECK").is_some() {
            let not_for_replication = if self.take_keyword("NOT").is_some() {
                let _ = self.expect_keyword("FOR");
                let _ = self.expect_keyword("REPLICATION");
                true
            } else {
                false
            };
            let _ = self.expect_punctuation("(");
            let Some(expression) = self.parse_predicate_expression()? else {
                return Ok(None);
            };
            let _ = self.expect_punctuation(")");
            return Ok(Some(TableConstraint {
                name,
                span: Span::new(start, self.previous_span().end)
                    .expect("check constraint tokens preserve order"),
                kind: TableConstraintKind::Check {
                    expression,
                    not_for_replication,
                },
            }));
        }
        if self.take_keyword("DEFAULT").is_some() {
            let parenthesized = self.take_punctuation("(").is_some();
            let Some(expression) = self.parse_scalar_expression(0)? else {
                return Ok(None);
            };
            if parenthesized {
                let _ = self.expect_punctuation(")");
            }
            let column = if self.take_keyword("FOR").is_some() {
                self.take_identifier()
            } else {
                None
            };
            return Ok(Some(TableConstraint {
                name,
                span: Span::new(start, self.previous_span().end)
                    .expect("default constraint tokens preserve order"),
                kind: TableConstraintKind::Default { expression, column },
            }));
        }
        if self.take_word("CONNECTION").is_some() && !inline {
            let _ = self.expect_punctuation("(");
            let Some(from) = self.parse_ddl_name("edge connection source node") else {
                return Ok(None);
            };
            let _ = self.expect_keyword("TO");
            let Some(to) = self.parse_ddl_name("edge connection target node") else {
                return Ok(None);
            };
            let _ = self.expect_punctuation(")");
            return Ok(Some(TableConstraint {
                name,
                span: Span::new(start, self.previous_span().end)
                    .expect("edge connection tokens preserve order"),
                kind: TableConstraintKind::Connection { from, to },
            }));
        }
        if name.is_some() {
            self.expected_token(
                "PRIMARY, UNIQUE, FOREIGN, CHECK, or DEFAULT",
                self.current().span,
            );
        }
        Ok(None)
    }

    #[allow(clippy::unnecessary_wraps)]
    fn parse_reference_options(&mut self) -> Result<Vec<DdlOption>, EngineError> {
        let mut options = Vec::new();
        while self.at_keyword("ON") {
            let start = self.advance().span.start;
            let Some(action) = self.take_identifier_or_ddl_keyword() else {
                break;
            };
            let mut words = vec![
                Identifier {
                    text: "ON".to_owned(),
                    span: Span::new(start, action.span.start).unwrap_or(action.span),
                },
                action,
            ];
            let cascade = if self.take_keyword("NO").is_some() {
                if self.take_word("ACTION").is_none() {
                    self.expected_token("ACTION", self.current().span);
                }
                Some("NO ACTION")
            } else if self.take_keyword("CASCADE").is_some() {
                Some("CASCADE")
            } else if self.take_keyword("SET").is_some() {
                if self.take_keyword("NULL").is_some() {
                    Some("SET NULL")
                } else {
                    let _ = self.expect_keyword("DEFAULT");
                    Some("SET DEFAULT")
                }
            } else {
                None
            };
            if let Some(text) = cascade {
                words.push(Identifier {
                    text: text.to_owned(),
                    span: self.previous_span(),
                });
            }
            options.push(DdlOption {
                words,
                value: None,
                enabled: None,
                preceded_by_comma: false,
                parenthesized: false,
                nested: Vec::new(),
                span: Span::new(start, self.previous_span().end)
                    .expect("reference option tokens preserve order"),
            });
        }
        Ok(options)
    }

    #[allow(clippy::if_not_else)]
    fn parse_index_definition(
        &mut self,
        action: DdlAction,
        unique: bool,
        clustered: Option<bool>,
    ) -> Result<IndexDefinition, EngineError> {
        if action == DdlAction::Drop {
            self.take_drop_if_exists();
        }
        let name = if let Some(name) = self.take_identifier_or_ddl_keyword() {
            name
        } else {
            self.expected_token("index name", self.current().span);
            self.missing_identifier()
        };
        let mut table = None;
        let mut columns = Vec::new();
        let mut include = Vec::new();
        let mut predicate = None;
        let mut drop_columns = Vec::new();
        let mut operation = None;
        let mut partition_option = None;
        if action != DdlAction::Drop {
            let _ = self.expect_keyword("ON");
            table = self.parse_ddl_name("index table");
            if action == DdlAction::Alter {
                operation = [
                    ("REBUILD", IndexOperation::Rebuild),
                    ("REORGANIZE", IndexOperation::Reorganize),
                    ("DISABLE", IndexOperation::Disable),
                    ("RESUME", IndexOperation::Resume),
                    ("PAUSE", IndexOperation::Pause),
                    ("ABORT", IndexOperation::Abort),
                    ("SET", IndexOperation::Set),
                ]
                .iter()
                .find_map(|(word, operation)| self.take_word(word).map(|_| *operation));
                if operation.is_none() {
                    self.expected_token("ALTER INDEX operation", self.current().span);
                } else if operation.is_some_and(IndexOperation::takes_partition) {
                    partition_option = self.parse_index_partition();
                }
            } else if self.take_punctuation("(").is_some() {
                columns = self.parse_index_columns_inside()?;
                let _ = self.expect_punctuation(")");
            }
            if action != DdlAction::Alter && self.take_keyword("INCLUDE").is_some() {
                let _ = self.expect_punctuation("(");
                include = self.parse_identifier_list()?;
                let _ = self.expect_punctuation(")");
            }
            if action != DdlAction::Alter && self.take_keyword("WHERE").is_some() {
                predicate = self.parse_predicate_expression()?;
            }
        } else {
            if self.take_keyword("ON").is_some() {
                table = self.parse_ddl_name("DROP INDEX table");
            }
            if self.take_punctuation("(").is_some() {
                drop_columns = self.parse_identifier_list()?;
                let _ = self.expect_punctuation(")");
            }
        }
        let mut options = match operation {
            Some(operation) if operation.takes_options() => {
                let scope = partition_option.as_ref().map_or(
                    tsql_model::IndexPartitionScope::Absent,
                    |option| {
                        tsql_model::IndexPartitionScope::of_options(std::slice::from_ref(option))
                    },
                );
                self.parse_index_options(operation, scope)
            }
            Some(_) => {
                if self.at_word("WITH") {
                    self.expected_token("end of the ALTER INDEX operation", self.current().span);
                    while !self.index_set_boundary() {
                        self.advance();
                    }
                }
                Vec::new()
            }
            None if action == DdlAction::Alter => Vec::new(),
            None => self.parse_parenthesized_ddl_options()?,
        };
        options.splice(0..0, partition_option);
        Ok(IndexDefinition {
            span: Span::new(name.span.start, self.previous_span().end.max(name.span.end))
                .expect("index tokens preserve order"),
            name,
            table,
            unique,
            clustered,
            columns,
            include,
            predicate,
            options,
            drop_columns,
            operation,
        })
    }

    fn parse_index_partition(&mut self) -> Option<DdlOption> {
        let keyword = self.take_word("PARTITION")?;
        if self.take_operator("=").is_none() {
            self.expected_token("`=` after PARTITION", self.current().span);
        }
        let span = self.current().span;
        let value = if let Some(all) = self.take_word("ALL") {
            Some(Expression::Name(Name {
                parts: vec![Identifier {
                    text: all.text,
                    span: all.span,
                }],
                span: all.span,
            }))
        } else if let Ok(Some(number)) = self.parse_scalar_expression(0) {
            Some(number)
        } else {
            self.expected_token("ALL or a partition number", span);
            None
        };
        Some(DdlOption {
            words: vec![Identifier {
                text: keyword.text,
                span: keyword.span,
            }],
            value,
            enabled: None,
            preceded_by_comma: false,
            parenthesized: false,
            nested: Vec::new(),
            span: Span::new(
                keyword.span.start,
                self.previous_span().end.max(keyword.span.start),
            )
            .expect("partition tokens preserve order"),
        })
    }

    fn parse_index_options(
        &mut self,
        operation: IndexOperation,
        partition: tsql_model::IndexPartitionScope,
    ) -> Vec<DdlOption> {
        let mut options = Vec::new();
        if operation == IndexOperation::Set {
            if self.expect_punctuation("(").is_none() {
                return options;
            }
        } else {
            if self.take_keyword("WITH").is_none() {
                return options;
            }
            if self.expect_punctuation("(").is_none() {
                self.synchronize_set_index_option();
                return options;
            }
        }
        loop {
            if self.at_punctuation(")") || self.index_set_boundary() {
                self.expected_token("index option", self.current().span);
                break;
            }
            let start = self.current().span.start;
            let Some(name) = self.take_identifier_or_ddl_keyword() else {
                self.expected_token("index option", self.current().span);
                self.synchronize_set_index_option();
                if self.take_punctuation(",").is_some() {
                    continue;
                }
                break;
            };
            let kind = tsql_model::IndexOptionKind::lookup(operation, partition, &name.text);
            if kind.is_none() {
                self.expected_token(
                    if operation == IndexOperation::Set {
                        "known SET index option"
                    } else {
                        "index option valid for this operation"
                    },
                    name.span,
                );
            }
            let (words, value, nested) = self.parse_index_option_body(
                kind,
                name,
                partition != tsql_model::IndexPartitionScope::Absent,
            );
            options.push(DdlOption {
                words,
                value,
                enabled: None,
                preceded_by_comma: !options.is_empty(),
                parenthesized: true,
                nested,
                span: Span::new(start, self.previous_span().end.max(start))
                    .expect("index option tokens preserve order"),
            });
            if !self.at_punctuation(",") && !self.at_punctuation(")") && !self.index_set_boundary()
            {
                self.expected_token("`,` or `)` after index option", self.current().span);
                self.synchronize_set_index_option();
            }
            if self.take_punctuation(",").is_none() {
                break;
            }
        }
        let _ = self.expect_punctuation(")");
        options
    }

    fn parse_index_option_body(
        &mut self,
        kind: Option<tsql_model::IndexOptionKind>,
        name: Identifier,
        has_partition: bool,
    ) -> (Vec<Identifier>, Option<Expression>, Vec<DdlOption>) {
        use tsql_model::IndexOptionKind as Kind;
        let name_span = name.span;
        let mut words = vec![name];
        let mut nested = Vec::new();
        if kind == Some(Kind::WaitAtLowPriority) {
            nested = self.parse_wait_at_low_priority_body();
            return (words, None, nested);
        }
        if self.take_operator("=").is_none() {
            self.expected_token("`=` after index option", self.current().span);
        }
        let value = match kind {
            Some(Kind::CompressionDelay | Kind::MaxDuration) => {
                let kind = kind.expect("matched a kind");
                let value = self.parse_index_integer(0, tsql_model::IndexOptionKind::MAX_INTEGER);
                if value.is_some() {
                    self.take_index_unit(kind, &mut words);
                }
                value
            }
            Some(Kind::FillFactor) => self.parse_index_integer(1, Kind::MAX_FILL_FACTOR),
            Some(Kind::MaxDop) => self.parse_index_integer(0, Kind::MAX_MAXDOP),
            Some(Kind::DataCompression) => {
                let value = self.parse_index_word_value(
                    &["NONE", "ROW", "PAGE", "COLUMNSTORE", "COLUMNSTORE_ARCHIVE"],
                    "NONE, ROW, PAGE, COLUMNSTORE, or COLUMNSTORE_ARCHIVE",
                );
                nested = self.parse_index_partition_ranges(has_partition, name_span);
                value
            }
            Some(Kind::XmlCompression) => {
                let value = self.parse_index_word_value(&["ON", "OFF"], "ON or OFF");
                nested = self.parse_index_partition_ranges(has_partition, name_span);
                value
            }
            Some(Kind::IgnoreDupKey) => {
                let value = self.parse_index_word_value(&["ON", "OFF"], "ON or OFF");
                if value
                    .as_ref()
                    .is_some_and(|value| expression_is_word(value, "ON"))
                    && self.at_punctuation("(")
                {
                    nested = self.parse_suppress_messages_body();
                }
                value
            }
            Some(Kind::Online) => {
                let value = self.parse_index_word_value(&["ON", "OFF"], "ON or OFF");
                if value
                    .as_ref()
                    .is_some_and(|value| expression_is_word(value, "ON"))
                    && self.take_punctuation("(").is_some()
                {
                    let start = self.current().span.start;
                    if let Some(wait) = self.take_identifier_or_ddl_keyword() {
                        if wait.text.eq_ignore_ascii_case("WAIT_AT_LOW_PRIORITY") {
                            let body = self.parse_wait_at_low_priority_body();
                            nested.push(DdlOption {
                                words: vec![wait],
                                value: None,
                                enabled: None,
                                preceded_by_comma: false,
                                parenthesized: true,
                                nested: body,
                                span: Span::new(start, self.previous_span().end.max(start))
                                    .expect("index option tokens preserve order"),
                            });
                        } else {
                            self.expected_token("WAIT_AT_LOW_PRIORITY", wait.span);
                            self.synchronize_index_group();
                        }
                    } else {
                        self.expected_token("WAIT_AT_LOW_PRIORITY", self.current().span);
                    }
                    let _ = self.expect_punctuation(")");
                }
                value
            }
            Some(Kind::Switch | Kind::WaitAtLowPriority) | None => {
                self.parse_index_word_value(&["ON", "OFF"], "ON or OFF")
            }
        };
        (words, value, nested)
    }

    fn parse_index_word_value(&mut self, allowed: &[&str], expected: &str) -> Option<Expression> {
        if allowed.iter().any(|word| self.at_word(word)) {
            let token = self.advance();
            Some(Expression::Name(Name {
                parts: vec![Identifier {
                    text: token.text,
                    span: token.span,
                }],
                span: token.span,
            }))
        } else {
            self.expected_token(expected, self.current().span);
            None
        }
    }

    fn parse_index_integer(&mut self, minimum: u32, maximum: u32) -> Option<Expression> {
        let is_integer = self.current().kind == tsql_model::TokenKind::Number
            && self
                .current()
                .text
                .bytes()
                .all(|byte| byte.is_ascii_digit());
        if !is_integer {
            self.expected_token("nonnegative integer", self.current().span);
            return None;
        }
        let token = self.advance();
        let in_range = token
            .text
            .parse::<u32>()
            .is_ok_and(|number| (minimum..=maximum).contains(&number));
        if !in_range {
            self.expected_token(&format!("integer from {minimum} to {maximum}"), token.span);
            return None;
        }
        Some(Expression::Literal(tsql_model::Literal {
            kind: tsql_model::LiteralKind::Number,
            text: token.text,
            span: token.span,
        }))
    }

    fn take_index_unit(&mut self, kind: tsql_model::IndexOptionKind, words: &mut Vec<Identifier>) {
        if matches!(
            self.current().kind,
            tsql_model::TokenKind::Keyword | tsql_model::TokenKind::Identifier
        ) && kind.is_unit_word(&self.current().text)
        {
            let token = self.advance();
            words.push(Identifier {
                text: token.text,
                span: token.span,
            });
        }
    }

    fn parse_index_partition_ranges(
        &mut self,
        has_partition: bool,
        name_span: Span,
    ) -> Vec<DdlOption> {
        let mut ranges = Vec::new();
        if !self.at_word("ON") {
            return ranges;
        }
        if !has_partition {
            self.expected_token("PARTITION clause before ON PARTITIONS", name_span);
        }
        self.advance();
        if self.take_word("PARTITIONS").is_none() {
            self.expected_token("PARTITIONS", self.current().span);
            return ranges;
        }
        if self.expect_punctuation("(").is_none() {
            return ranges;
        }
        loop {
            let start = self.current().span.start;
            let Ok(Some(from)) = self.parse_scalar_expression(0) else {
                self.expected_token("partition number", self.current().span);
                self.synchronize_index_group();
                break;
            };
            let mut nested = Vec::new();
            if self.take_word("TO").is_some() {
                let to_start = self.current().span.start;
                if let Ok(Some(to)) = self.parse_scalar_expression(0) {
                    nested.push(plain_index_option(
                        Vec::new(),
                        Some(to),
                        Vec::new(),
                        false,
                        to_start,
                        self.previous_span().end,
                    ));
                } else {
                    self.expected_token("partition number", self.current().span);
                    self.synchronize_index_group();
                    break;
                }
            }
            ranges.push(plain_index_option(
                Vec::new(),
                Some(from),
                nested,
                !ranges.is_empty(),
                start,
                self.previous_span().end,
            ));
            if self.take_punctuation(",").is_none() {
                break;
            }
        }
        let _ = self.expect_punctuation(")");
        ranges
    }

    fn parse_suppress_messages_body(&mut self) -> Vec<DdlOption> {
        let mut nested = Vec::new();
        if self.expect_punctuation("(").is_none() {
            return nested;
        }
        let start = self.current().span.start;
        if let Some(name) = self.take_word("SUPPRESS_MESSAGES") {
            if self.take_operator("=").is_none() {
                self.expected_token("`=` after SUPPRESS_MESSAGES", self.current().span);
            }
            let value = self.parse_index_word_value(&["ON", "OFF"], "ON or OFF");
            nested.push(plain_index_option(
                vec![Identifier {
                    text: name.text,
                    span: name.span,
                }],
                value,
                Vec::new(),
                false,
                start,
                self.previous_span().end,
            ));
        } else {
            self.expected_token("SUPPRESS_MESSAGES", self.current().span);
            self.synchronize_index_group();
        }
        let _ = self.expect_punctuation(")");
        nested
    }

    fn parse_wait_at_low_priority_body(&mut self) -> Vec<DdlOption> {
        let mut nested = Vec::new();
        if self.expect_punctuation("(").is_none() {
            return nested;
        }
        let start = self.current().span.start;
        let Some(duration) = self.take_word("MAX_DURATION") else {
            self.expected_token("MAX_DURATION", self.current().span);
            self.synchronize_index_group();
            let _ = self.take_punctuation(")");
            return nested;
        };
        let mut words = vec![Identifier {
            text: duration.text,
            span: duration.span,
        }];
        if self.take_operator("=").is_none() {
            self.expected_token("`=` after MAX_DURATION", self.current().span);
        }
        let value = self.parse_index_integer(0, tsql_model::IndexOptionKind::MAX_INTEGER);
        if value.is_some() {
            self.take_index_unit(tsql_model::IndexOptionKind::MaxDuration, &mut words);
        }
        nested.push(plain_index_option(
            words,
            value,
            Vec::new(),
            false,
            start,
            self.previous_span().end,
        ));
        if self.expect_punctuation(",").is_none() {
            self.synchronize_index_group();
            let _ = self.take_punctuation(")");
            return nested;
        }
        let start = self.current().span.start;
        if let Some(abort) = self.take_word("ABORT_AFTER_WAIT") {
            if self.take_operator("=").is_none() {
                self.expected_token("`=` after ABORT_AFTER_WAIT", self.current().span);
            }
            let value = self
                .parse_index_word_value(&["NONE", "SELF", "BLOCKERS"], "NONE, SELF, or BLOCKERS");
            nested.push(plain_index_option(
                vec![Identifier {
                    text: abort.text,
                    span: abort.span,
                }],
                value,
                Vec::new(),
                true,
                start,
                self.previous_span().end,
            ));
        } else {
            self.expected_token("ABORT_AFTER_WAIT", self.current().span);
            self.synchronize_index_group();
        }
        let _ = self.expect_punctuation(")");
        nested
    }

    fn synchronize_index_group(&mut self) {
        while !self.at_punctuation(")") && !self.index_set_boundary() {
            self.advance();
        }
    }

    fn index_set_boundary(&self) -> bool {
        self.is_statement_boundary_for_ddl()
            || [
                "END",
                "ELSE",
                "BEGIN",
                "IF",
                "WHILE",
                "INSERT",
                "UPDATE",
                "DELETE",
                "MERGE",
                "DECLARE",
                "SET",
                "PRINT",
                "RETURN",
                "BREAK",
                "CONTINUE",
                "THROW",
                "RAISERROR",
                "COMMIT",
                "ROLLBACK",
                "SAVE",
                "WAITFOR",
                "GOTO",
                "EXEC",
                "EXECUTE",
                "OPEN",
                "CLOSE",
                "DEALLOCATE",
                "FETCH",
                "USE",
                "BULK",
                "BACKUP",
                "RESTORE",
                "DBCC",
                "KILL",
                "CHECKPOINT",
                "RECONFIGURE",
                "SHUTDOWN",
                "TRUNCATE",
                "ENABLE",
                "DISABLE",
            ]
            .iter()
            .any(|word| self.at_keyword(word))
    }

    fn synchronize_set_index_option(&mut self) {
        while !self.at_punctuation(",") && !self.at_punctuation(")") && !self.index_set_boundary() {
            self.advance();
        }
    }

    fn parse_index_columns(&mut self) -> Result<Vec<IndexColumn>, EngineError> {
        if self.take_punctuation("(").is_none() {
            self.expected_token("`(` before index columns", self.current().span);
            return Ok(Vec::new());
        }
        let columns = self.parse_index_columns_inside()?;
        let _ = self.expect_punctuation(")");
        Ok(columns)
    }

    fn parse_index_columns_inside(&mut self) -> Result<Vec<IndexColumn>, EngineError> {
        let mut columns = Vec::new();
        while let Some(expression) = self.parse_scalar_expression(0)? {
            let direction = if self.take_keyword("ASC").is_some() {
                Some(tsql_model::SortDirection::Ascending)
            } else if self.take_keyword("DESC").is_some() {
                Some(tsql_model::SortDirection::Descending)
            } else {
                None
            };
            columns.push(IndexColumn {
                span: Span::new(expression.span().start, self.previous_span().end)
                    .expect("index column tokens preserve order"),
                expression,
                direction,
            });
            if self.take_punctuation(",").is_none() {
                break;
            }
        }
        Ok(columns)
    }

    fn parse_view_definition(&mut self, action: DdlAction) -> Result<ViewDefinition, EngineError> {
        let name = self
            .parse_ddl_name("view name")
            .unwrap_or_else(|| self.missing_name());
        let columns = if self.take_punctuation("(").is_some() {
            let values = self.parse_identifier_list()?;
            let _ = self.expect_punctuation(")");
            values
        } else {
            Vec::new()
        };
        let options = self.parse_with_clause_options()?;
        let query = if action == DdlAction::Drop {
            None
        } else {
            let _ = self.expect_keyword("AS");
            if self.at_keyword("SELECT") || self.at_keyword("WITH") {
                Some(Box::new(self.parse_select()?))
            } else {
                self.expected_token("SELECT view definition", self.current().span);
                None
            }
        };
        Ok(ViewDefinition {
            span: Span::new(name.span.start, self.previous_span().end.max(name.span.end))
                .expect("view tokens preserve order"),
            name,
            columns,
            options,
            query,
        })
    }

    fn parse_synonym_definition(
        &mut self,
        action: DdlAction,
    ) -> Result<SynonymDefinition, EngineError> {
        if action == DdlAction::Alter {
            return Err(EngineError::Unsupported("ALTER SYNONYM syntax"));
        }
        let name = self
            .parse_ddl_name("synonym name")
            .unwrap_or_else(|| self.missing_name());
        let target = if action == DdlAction::Drop {
            None
        } else {
            let _ = self.expect_keyword("FOR");
            self.parse_ddl_name("synonym target")
        };
        Ok(SynonymDefinition {
            span: Span::new(name.span.start, self.previous_span().end.max(name.span.end))
                .expect("synonym tokens preserve order"),
            name,
            target,
        })
    }

    fn parse_sequence_definition(
        &mut self,
        action: DdlAction,
    ) -> Result<SequenceDefinition, EngineError> {
        let name = self
            .parse_ddl_name("sequence name")
            .unwrap_or_else(|| self.missing_name());
        let mut data_type = None;
        let mut options = Vec::new();
        while action != DdlAction::Drop && !self.is_statement_boundary_for_ddl() {
            if self.take_keyword("AS").is_some() {
                data_type = Some(self.parse_data_type()?);
                continue;
            }
            if self.at_keyword("START")
                || self.at_keyword("INCREMENT")
                || self.at_keyword("MINVALUE")
                || self.at_keyword("MAXVALUE")
                || self.at_keyword("CACHE")
                || self.at_keyword("CYCLE")
                || self.at_keyword("NO")
                || self.at_word("RESTART")
            {
                options.push(self.parse_sequence_option()?);
                continue;
            }
            break;
        }
        Ok(SequenceDefinition {
            span: Span::new(name.span.start, self.previous_span().end.max(name.span.end))
                .expect("sequence tokens preserve order"),
            name,
            data_type,
            options,
        })
    }

    fn parse_sequence_option(&mut self) -> Result<DdlOption, EngineError> {
        let start = self.current().span.start;
        let mut words = Vec::new();
        let enabled = if self.take_keyword("NO").is_some() {
            words.push(Identifier {
                text: "NO".to_owned(),
                span: self.previous_span(),
            });
            Some(false)
        } else {
            None
        };
        if let Some(word) = self.take_identifier_or_ddl_keyword() {
            words.push(word);
        }
        if matches!(
            words.last().map(|word| word.text.as_str()),
            Some("START" | "INCREMENT" | "RESTART")
        ) {
            let _ = self.expect_keyword(
                if words.last().is_some_and(|word| word.text == "INCREMENT") {
                    "BY"
                } else {
                    "WITH"
                },
            );
        }
        let option_name = words.last().map_or("", |word| word.text.as_str());
        let value = if enabled == Some(false) || option_name == "CYCLE" {
            None
        } else {
            self.parse_scalar_expression(0)?
        };
        Ok(DdlOption {
            words,
            value,
            enabled,
            preceded_by_comma: false,
            parenthesized: false,
            nested: Vec::new(),
            span: Span::new(start, self.previous_span().end)
                .expect("sequence option tokens preserve order"),
        })
    }

    #[allow(clippy::too_many_lines)]
    fn parse_program_definition(
        &mut self,
        action: DdlAction,
        kind: ProgramKind,
    ) -> Result<ProgramDefinition, EngineError> {
        let name = self
            .parse_ddl_name("program name")
            .unwrap_or_else(|| self.missing_name());
        let mut parameters = Vec::new();
        if action != DdlAction::Drop && self.take_punctuation("(").is_some() {
            while !self.at_punctuation(")") && !self.at_end() {
                parameters.push(self.parse_procedure_parameter()?);
                if self.take_punctuation(",").is_none() {
                    break;
                }
            }
            let _ = self.expect_punctuation(")");
        } else if action != DdlAction::Drop && kind == ProgramKind::Procedure {
            while self.current().kind == tsql_model::TokenKind::Variable {
                parameters.push(self.parse_procedure_parameter()?);
                if self.take_punctuation(",").is_none() {
                    break;
                }
            }
        }
        let mut returns = None;
        if action != DdlAction::Drop && kind == ProgramKind::Function {
            let _ = self.expect_keyword("RETURNS");
            if self.take_keyword("TABLE").is_some() {
                let table = if self.take_punctuation("(").is_some() {
                    let mut elements = Vec::new();
                    while !self.at_punctuation(")") && !self.at_end() {
                        if let Some(element) = self.parse_table_element()? {
                            elements.push(element);
                        }
                        if self.take_punctuation(",").is_none() {
                            break;
                        }
                    }
                    let _ = self.expect_punctuation(")");
                    elements
                } else {
                    Vec::new()
                };
                returns = Some(ProgramReturn::Table(table));
            } else {
                returns = Some(ProgramReturn::Scalar(self.parse_data_type()?));
            }
        }
        let options = if action == DdlAction::Drop {
            Vec::new()
        } else {
            self.parse_program_options()?
        };
        let body = if action == DdlAction::Drop {
            Vec::new()
        } else {
            let _ = self.expect_keyword("AS");
            self.parse_program_body()?
        };
        if kind == ProgramKind::Function
            && matches!(&returns, Some(ProgramReturn::Table(elements)) if elements.is_empty())
            && !matches!(body.as_slice(), [Statement::Select(_)])
        {
            self.expected_token("RETURN SELECT or RETURN WITH", self.current().span);
        }
        Ok(ProgramDefinition {
            span: Span::new(name.span.start, self.previous_span().end.max(name.span.end))
                .expect("program tokens preserve order"),
            kind,
            name,
            parameters,
            returns,
            options,
            body,
        })
    }

    fn parse_procedure_parameter(&mut self) -> Result<ProcedureParameter, EngineError> {
        let token = self.advance();
        let name = Identifier {
            text: token.text,
            span: token.span,
        };
        let data_type = self.parse_data_type()?;
        let mut default = None;
        let mut output = false;
        let mut readonly = false;
        loop {
            if self.take_operator("=").is_some() {
                default = self.parse_scalar_expression(0)?;
            } else if self.take_keyword("OUTPUT").is_some() || self.take_keyword("OUT").is_some() {
                output = true;
            } else if self.take_keyword("READONLY").is_some() {
                readonly = true;
            } else {
                break;
            }
        }
        Ok(ProcedureParameter {
            span: Span::new(name.span.start, self.previous_span().end.max(name.span.end))
                .expect("parameter tokens preserve order"),
            name,
            data_type,
            default,
            output,
            readonly,
        })
    }

    fn parse_program_body(&mut self) -> Result<Vec<Statement>, EngineError> {
        if self.at_word("EXTERNAL") {
            return Err(EngineError::Unsupported("CLR program body"));
        }
        let mut body = Vec::new();
        if self.at_keyword("BEGIN") {
            body.push(self.parse_statement()?);
            return Ok(body);
        }
        if self.at_keyword("RETURN")
            && (self.peek_keyword(1, "SELECT") || self.peek_keyword(1, "WITH"))
        {
            self.advance();
            body.push(Statement::Select(self.parse_select()?));
            return Ok(body);
        }
        while !self.at_end() && !self.is_go_separator() {
            if self.at_punctuation(";") {
                body.push(Statement::Empty {
                    span: self.advance().span,
                });
                continue;
            }
            let before = self.position;
            body.push(self.parse_statement()?);
            if self.position == before {
                self.error(
                    super::UNCONSUMED_INPUT,
                    "program body parser made no progress".to_owned(),
                    self.current().span,
                );
                self.advance();
            }
        }
        if body.is_empty() {
            self.expected_token("program body", self.current().span);
        }
        Ok(body)
    }

    fn parse_trigger_definition(
        &mut self,
        action: DdlAction,
    ) -> Result<TriggerDefinition, EngineError> {
        let name = self
            .parse_ddl_name("trigger name")
            .unwrap_or_else(|| self.missing_name());
        let mut target = None;
        let mut events = Vec::new();
        let mut database_scope = false;
        let mut server_scope = false;
        if action != DdlAction::Drop {
            let _ = self.expect_keyword("ON");
            if self.take_keyword("ALL").is_some() && self.take_keyword("SERVER").is_some() {
                server_scope = true;
            } else if self.take_keyword("DATABASE").is_some() {
                database_scope = true;
            } else {
                target = self.parse_ddl_name("trigger target");
            }
            let options = if self.take_keyword("WITH").is_some() {
                self.parse_program_option_list()?
            } else {
                Vec::new()
            };
            if self.take_keyword("FOR").is_none()
                && self.take_keyword("AFTER").is_none()
                && self.take_keyword("INSTEAD").is_some()
                && self.take_word("OF").is_none()
            {
                self.expected_token("OF", self.current().span);
            }
            while let Some(event) = self.take_identifier_or_ddl_keyword() {
                events.push(event);
                if self.take_punctuation(",").is_none() {
                    break;
                }
            }
            let _ = self.expect_keyword("AS");
            let body = self.parse_program_body()?;
            return Ok(TriggerDefinition {
                span: Span::new(name.span.start, self.previous_span().end.max(name.span.end))
                    .expect("trigger tokens preserve order"),
                name,
                target,
                events,
                database_scope,
                server_scope,
                options,
                body,
            });
        }
        if self.take_keyword("ON").is_some() {
            if self.take_keyword("ALL").is_some() && self.take_keyword("SERVER").is_some() {
                server_scope = true;
            } else if self.take_keyword("DATABASE").is_some() {
                database_scope = true;
            } else {
                target = self.parse_ddl_name("DROP TRIGGER target");
            }
        }
        Ok(TriggerDefinition {
            span: Span::new(name.span.start, self.previous_span().end.max(name.span.end))
                .expect("DROP TRIGGER tokens preserve order"),
            name,
            target,
            events,
            database_scope,
            server_scope,
            options: Vec::new(),
            body: Vec::new(),
        })
    }

    fn parse_type_definition(&mut self, action: DdlAction) -> Result<TypeDefinition, EngineError> {
        if action == DdlAction::Alter {
            return Err(EngineError::Unsupported("ALTER TYPE syntax"));
        }
        let name = self
            .parse_ddl_name("type name")
            .unwrap_or_else(|| self.missing_name());
        let mut data_type = None;
        let mut from_alias = false;
        let mut table = Vec::new();
        let mut options = Vec::new();
        if action != DdlAction::Drop {
            if self.take_keyword("AS").is_some() {
                if self.take_keyword("TABLE").is_some() {
                    let _ = self.expect_punctuation("(");
                    while !self.at_punctuation(")") && !self.at_end() {
                        if let Some(element) = self.parse_table_element()? {
                            table.push(element);
                        }
                        if self.take_punctuation(",").is_none() {
                            break;
                        }
                    }
                    if table.is_empty() {
                        self.expected_token("table type element", self.current().span);
                    }
                    let _ = self.expect_punctuation(")");
                } else {
                    data_type = Some(self.parse_data_type()?);
                }
                options = self.parse_parenthesized_ddl_options()?;
            } else if self.take_keyword("FROM").is_some() {
                from_alias = true;
                data_type = Some(self.parse_data_type()?);
                let nullability_start = self.current().span.start;
                let words = if let Some(not) = self.take_keyword("NOT") {
                    let null = self
                        .expect_keyword("NULL")
                        .unwrap_or_else(|| self.current().clone());
                    vec![
                        Identifier {
                            text: not.text,
                            span: not.span,
                        },
                        Identifier {
                            text: null.text,
                            span: null.span,
                        },
                    ]
                } else if let Some(null) = self.take_keyword("NULL") {
                    vec![Identifier {
                        text: null.text,
                        span: null.span,
                    }]
                } else {
                    Vec::new()
                };
                if !words.is_empty() {
                    options.push(DdlOption {
                        words,
                        value: None,
                        enabled: None,
                        preceded_by_comma: false,
                        parenthesized: false,
                        nested: Vec::new(),
                        span: Span::new(nullability_start, self.previous_span().end)
                            .expect("type nullability tokens preserve order"),
                    });
                }
            } else {
                return Err(EngineError::Unsupported("CREATE TYPE CLR/assembly syntax"));
            }
        }
        Ok(TypeDefinition {
            span: Span::new(name.span.start, self.previous_span().end.max(name.span.end))
                .expect("type tokens preserve order"),
            name,
            data_type,
            from_alias,
            table,
            options,
        })
    }

    fn parse_principal_definition(
        &mut self,
        action: DdlAction,
        kind: PrincipalKind,
    ) -> Result<PrincipalDefinition, EngineError> {
        let name = if kind == PrincipalKind::Login && self.at_word("AS") {
            self.missing_name()
        } else {
            self.parse_ddl_name("principal name")
                .unwrap_or_else(|| self.missing_name())
        };
        let options = if action == DdlAction::Drop {
            Vec::new()
        } else {
            self.parse_principal_options()?
        };
        Ok(PrincipalDefinition {
            span: Span::new(name.span.start, self.previous_span().end.max(name.span.end))
                .expect("principal tokens preserve order"),
            kind,
            name,
            options,
        })
    }

    fn parse_principal_options(&mut self) -> Result<Vec<DdlOption>, EngineError> {
        let mut options = Vec::new();
        loop {
            if (self.at_keyword("ADD") || self.at_keyword("DROP")) && self.peek_word(1, "MEMBER") {
                let start = self.current().span.start;
                let action = self.advance();
                let member = self.advance();
                let Some(principal) = self.parse_ddl_name("role member") else {
                    break;
                };
                options.push(DdlOption {
                    words: vec![
                        Identifier {
                            text: action.text,
                            span: action.span,
                        },
                        Identifier {
                            text: member.text,
                            span: member.span,
                        },
                        Identifier {
                            text: principal
                                .parts
                                .iter()
                                .map(|part| part.text.as_str())
                                .collect::<Vec<_>>()
                                .join("."),
                            span: principal.span,
                        },
                    ],
                    value: None,
                    enabled: None,
                    preceded_by_comma: false,
                    parenthesized: false,
                    nested: Vec::new(),
                    span: Span::new(start, principal.span.end)
                        .expect("role membership tokens preserve order"),
                });
                continue;
            }
            if self.at_word("WITHOUT") {
                let start = self.advance().span.start;
                let mut words = vec![Identifier {
                    text: "WITHOUT".to_owned(),
                    span: Span::new(start, start + "WITHOUT".len())
                        .expect("WITHOUT keyword span preserves order"),
                }];
                if let Some(word) = self.take_identifier_or_ddl_keyword() {
                    words.push(word);
                }
                options.push(DdlOption {
                    words,
                    value: None,
                    enabled: None,
                    preceded_by_comma: false,
                    parenthesized: false,
                    nested: Vec::new(),
                    span: Span::new(start, self.previous_span().end)
                        .expect("WITHOUT LOGIN tokens preserve order"),
                });
                continue;
            }
            let connector = if let Some(token) = self.take_keyword("WITH") {
                Some(token)
            } else if let Some(token) = self.take_keyword("FROM") {
                Some(token)
            } else if let Some(token) = self.take_keyword("FOR") {
                Some(token)
            } else {
                self.take_keyword("AUTHORIZATION")
            };
            if let Some(connector) = connector {
                let mut group = self.parse_option_list_until_body()?;
                if let Some(first) = group.first_mut() {
                    first.words.insert(
                        0,
                        Identifier {
                            text: connector.text,
                            span: connector.span,
                        },
                    );
                    first.span.start = connector.span.start;
                }
                options.extend(group);
                continue;
            }
            if self.at_keyword("ENCRYPTION") {
                options.extend(self.parse_option_list_until_body()?);
                continue;
            }
            break;
        }
        Ok(options)
    }

    fn parse_program_options(&mut self) -> Result<Vec<DdlOption>, EngineError> {
        if self.take_keyword("WITH").is_some() {
            self.parse_program_option_list()
        } else {
            Ok(Vec::new())
        }
    }

    fn parse_program_option_list(&mut self) -> Result<Vec<DdlOption>, EngineError> {
        self.parse_option_list_until_body()
    }

    fn parse_with_clause_options(&mut self) -> Result<Vec<DdlOption>, EngineError> {
        if self.take_keyword("WITH").is_some() {
            self.parse_option_list_until_body()
        } else {
            Ok(Vec::new())
        }
    }

    fn parse_storage_options(&mut self) -> Result<Vec<DdlOption>, EngineError> {
        let mut options = Vec::new();
        while self.at_keyword("ON")
            || self.at_word("TEXTIMAGE_ON")
            || self.at_word("FILESTREAM_ON")
            || self.at_keyword("WITH")
            || self.at_keyword("AS")
        {
            if self.at_keyword("AS") && (self.peek_word(1, "NODE") || self.peek_word(1, "EDGE")) {
                let start = self.advance().span.start;
                let graph_kind = self.advance();
                options.push(DdlOption {
                    words: vec![
                        Identifier {
                            text: "AS".to_owned(),
                            span: Span::new(start, graph_kind.span.start)
                                .unwrap_or(graph_kind.span),
                        },
                        Identifier {
                            text: graph_kind.text,
                            span: graph_kind.span,
                        },
                    ],
                    value: None,
                    enabled: None,
                    preceded_by_comma: false,
                    parenthesized: false,
                    nested: Vec::new(),
                    span: Span::new(start, self.previous_span().end)
                        .expect("graph table tokens preserve order"),
                });
                continue;
            }
            if self.at_keyword("WITH") {
                options.extend(self.parse_parenthesized_ddl_options()?);
            } else {
                let start = self.advance().span.start;
                let mut words = vec![Identifier {
                    text: self.previous_span_text(),
                    span: self.previous_span(),
                }];
                if self.take_punctuation("(").is_none() {
                    if let Some(value) = self.parse_ddl_name("storage target") {
                        words.push(Identifier {
                            text: value
                                .parts
                                .iter()
                                .map(|part| part.text.as_str())
                                .collect::<Vec<_>>()
                                .join("."),
                            span: value.span,
                        });
                    }
                } else {
                    words.extend(self.parse_identifier_list()?);
                    let _ = self.expect_punctuation(")");
                }
                options.push(DdlOption {
                    words,
                    value: None,
                    enabled: None,
                    preceded_by_comma: false,
                    parenthesized: false,
                    nested: Vec::new(),
                    span: Span::new(start, self.previous_span().end)
                        .expect("storage option tokens preserve order"),
                });
            }
        }
        Ok(options)
    }

    fn parse_option_list_until_body(&mut self) -> Result<Vec<DdlOption>, EngineError> {
        let mut options = Vec::new();
        let mut preceded_by_comma = false;
        loop {
            if self.at_keyword("AS")
                || self.at_keyword("WITH")
                || self.at_keyword("FROM")
                || self.at_keyword("FOR")
                || self.at_keyword("AUTHORIZATION")
                || self.is_statement_boundary_for_ddl()
            {
                break;
            }
            let start = self.current().span.start;
            let mut words = Vec::new();
            while let Some(word) = self.take_identifier_or_ddl_keyword() {
                words.push(word);
                if self.at_operator("=")
                    || self.at_punctuation(",")
                    || self.at_keyword("AS")
                    || self.at_keyword("WITH")
                    || self.at_keyword("FROM")
                    || self.at_keyword("FOR")
                    || self.at_keyword("AUTHORIZATION")
                {
                    break;
                }
                if [
                    "BY", "PASSWORD", "SCHEMA", "DATABASE", "SID", "OWNER", "LANGUAGE",
                ]
                .iter()
                .any(|word| {
                    words
                        .last()
                        .is_some_and(|last| last.text.eq_ignore_ascii_case(word))
                }) {
                    break;
                }
            }
            let value = if self.take_operator("=").is_some()
                || self.at_keyword("ON")
                || self.at_keyword("OFF")
            {
                if self.take_keyword("ON").is_some() {
                    Some(Expression::Name(Name {
                        parts: vec![Identifier {
                            text: "ON".to_owned(),
                            span: self.previous_span(),
                        }],
                        span: self.previous_span(),
                    }))
                } else if self.take_keyword("OFF").is_some() {
                    Some(Expression::Name(Name {
                        parts: vec![Identifier {
                            text: "OFF".to_owned(),
                            span: self.previous_span(),
                        }],
                        span: self.previous_span(),
                    }))
                } else {
                    self.parse_scalar_expression(0)?
                }
            } else {
                None
            };
            if words.is_empty() {
                self.expected_token("DDL option", self.current().span);
                break;
            }
            options.push(DdlOption {
                words,
                value,
                enabled: None,
                preceded_by_comma,
                parenthesized: false,
                nested: Vec::new(),
                span: Span::new(start, self.previous_span().end)
                    .expect("option tokens preserve order"),
            });
            if self.take_punctuation(",").is_none() {
                if self.at_keyword("AS") || self.is_statement_boundary_for_ddl() {
                    break;
                }
                if !self.at_identifier() && !self.current_is_ddl_keyword() {
                    break;
                }
                preceded_by_comma = false;
            } else {
                preceded_by_comma = true;
            }
        }
        Ok(options)
    }

    fn parse_parenthesized_ddl_options(&mut self) -> Result<Vec<DdlOption>, EngineError> {
        if self.take_keyword("WITH").is_none() {
            return Ok(Vec::new());
        }
        let Some(open) = self.take_punctuation("(") else {
            return self.parse_program_option_list();
        };
        let options = self.parse_ddl_option_entries()?;
        let _ = self.expect_punctuation(")").unwrap_or(open);
        Ok(options)
    }

    fn parse_ddl_option_entries(&mut self) -> Result<Vec<DdlOption>, EngineError> {
        let mut options = Vec::new();
        let mut preceded_by_comma = false;
        while !self.at_punctuation(")") && !self.at_end() {
            let start = self.current().span.start;
            let mut words = Vec::new();
            while let Some(word) = self.take_identifier_or_ddl_keyword() {
                words.push(word);
                if self.at_operator("=") || self.at_punctuation(",") || self.at_punctuation(")") {
                    break;
                }
            }
            let value = if self.take_operator("=").is_some() {
                self.parse_option_value()?
            } else {
                None
            };
            if words.is_empty() && value.is_none() {
                self.expected_token("DDL option", self.current().span);
            }
            let nested = if self.take_punctuation("(").is_some() {
                let values = self.parse_ddl_option_entries()?;
                let _ = self.expect_punctuation(")");
                values
            } else {
                Vec::new()
            };
            options.push(DdlOption {
                words,
                value,
                enabled: None,
                preceded_by_comma,
                parenthesized: true,
                nested,
                span: Span::new(start, self.previous_span().end.max(start))
                    .expect("parenthesized option tokens preserve order"),
            });
            if self.take_punctuation(",").is_none() {
                break;
            }
            preceded_by_comma = true;
        }
        Ok(options)
    }

    pub(super) fn parse_permission_statement(&mut self) -> Result<Statement, EngineError> {
        let start = self.current().span.start;
        let action = match self.advance().text.to_ascii_uppercase().as_str() {
            "GRANT" => PermissionAction::Grant,
            "DENY" => PermissionAction::Deny,
            "REVOKE" => PermissionAction::Revoke,
            _ => unreachable!("permission dispatch guarantees an action"),
        };
        let revoke_grant_option = self.parse_revoke_grant_option(action);
        let mut permissions = Vec::new();
        while !self.at_keyword("ON") && !self.at_keyword("TO") && !self.at_keyword("FROM") {
            let permission_start = self.current().span.start;
            let mut text = String::new();
            while let Some(word) = self.take_identifier_or_ddl_keyword() {
                if !text.is_empty() {
                    text.push(' ');
                }
                text.push_str(&word.text);
                if self.at_punctuation("(")
                    || self.at_punctuation(",")
                    || self.at_keyword("ON")
                    || self.at_keyword("TO")
                    || self.at_keyword("FROM")
                {
                    break;
                }
            }
            let mut columns = Vec::new();
            if self.take_punctuation("(").is_some() {
                columns = self.parse_identifier_list()?;
                let _ = self.expect_punctuation(")");
            }
            if text.is_empty() {
                self.expected_token("permission name", self.current().span);
                break;
            }
            permissions.push(Permission {
                name: Identifier {
                    text,
                    span: Span::new(permission_start, self.previous_span().end)
                        .expect("permission tokens preserve order"),
                },
                columns,
                span: Span::new(permission_start, self.previous_span().end)
                    .expect("permission tokens preserve order"),
            });
            if self.take_punctuation(",").is_none() {
                break;
            }
        }
        let target = if self.take_keyword("ON").is_some() {
            Some(self.parse_permission_target()?)
        } else {
            None
        };
        if let Some(column) = target.as_ref().and_then(|target| target.columns.first()) {
            if permissions
                .iter()
                .any(|permission| !permission.columns.is_empty())
            {
                self.error(
                    super::DUPLICATE_PERMISSION_COLUMNS,
                    "a column list cannot appear on both the permission and the target".to_owned(),
                    column.span,
                );
            }
        }
        let principal_keyword = if action == PermissionAction::Revoke {
            self.take_keyword("FROM")
                .or_else(|| self.take_keyword("TO"))
        } else {
            self.take_keyword("TO")
        };
        if principal_keyword.is_none() {
            self.expected_token(
                if action == PermissionAction::Revoke {
                    "FROM"
                } else {
                    "TO"
                },
                self.current().span,
            );
        }
        let principals = self.parse_name_list("permission principal", ",")?;
        let (grant_option, cascade, as_principal) =
            self.parse_permission_trailing_options(action, revoke_grant_option);
        Ok(Statement::Permission(PermissionStatement {
            action,
            permissions,
            target,
            principals,
            grant_option,
            cascade,
            as_principal,
            span: Span::new(start, self.previous_span().end)
                .expect("permission tokens preserve order"),
        }))
    }

    fn parse_permission_trailing_options(
        &mut self,
        action: PermissionAction,
        revoke_grant_option: bool,
    ) -> (bool, bool, Option<Name>) {
        let cascade_token = self.take_keyword("CASCADE");
        let with_token = self.take_keyword("WITH");
        let with_grant_option = if let Some(with) = with_token {
            let grant = self.expect_keyword("GRANT");
            let option = self.expect_keyword("OPTION");
            match (grant, option) {
                (Some(_), Some(option)) => {
                    if action != PermissionAction::Grant {
                        self.error(
                            super::EXPECTED_TOKEN,
                            "WITH GRANT OPTION is valid only with GRANT".to_owned(),
                            Span::new(with.span.start, option.span.end)
                                .expect("grant-option tokens preserve order"),
                        );
                    }
                    true
                }
                _ => false,
            }
        } else {
            false
        };
        if let Some(cascade) = &cascade_token {
            if action == PermissionAction::Grant {
                self.error(
                    super::EXPECTED_TOKEN,
                    "CASCADE is not valid with GRANT".to_owned(),
                    cascade.span,
                );
            }
        }
        let as_principal = if self.take_keyword("AS").is_some() {
            self.parse_ddl_name("grantor")
        } else {
            None
        };
        let cascade = cascade_token.is_some();
        let grant_option =
            revoke_grant_option || (action == PermissionAction::Grant && with_grant_option);
        (grant_option, cascade, as_principal)
    }

    fn parse_revoke_grant_option(&mut self, action: PermissionAction) -> bool {
        if self.at_keyword("GRANT")
            && self.peek_keyword(1, "OPTION")
            && !self.peek_keyword(2, "FOR")
        {
            let start = self.advance().span.start;
            let end = self.advance().span.end;
            self.error(
                super::EXPECTED_TOKEN,
                "GRANT OPTION must be followed by FOR".to_owned(),
                Span::new(start, end).expect("grant-option tokens preserve order"),
            );
            return false;
        }
        if !self.at_keyword("GRANT")
            || !self.peek_keyword(1, "OPTION")
            || !self.peek_keyword(2, "FOR")
        {
            return false;
        }
        let start = self.advance().span.start;
        self.advance();
        let end = self.advance().span.end;
        if action != PermissionAction::Revoke {
            self.error(
                super::EXPECTED_TOKEN,
                "GRANT OPTION FOR is valid only with REVOKE".to_owned(),
                Span::new(start, end).expect("grant-option tokens preserve order"),
            );
        }
        action == PermissionAction::Revoke
    }

    #[allow(clippy::unnecessary_wraps)]
    fn parse_permission_target(&mut self) -> Result<PermissionTarget, EngineError> {
        let start = self.current().span.start;
        let mut class = None;
        if let Some(word_count) = self.permission_class_word_count() {
            let first = self.current().span;
            let mut words = Vec::with_capacity(word_count);
            for _ in 0..word_count {
                words.push(self.advance());
            }
            self.advance();
            let last = words.last().expect("class has a word").span;
            let class_span = Span::new(first.start, last.end).expect("class words preserve order");
            let text = words
                .iter()
                .map(|word| word.text.as_str())
                .collect::<Vec<_>>()
                .join(" ");
            if !self.is_supported_securable_class(&text) {
                self.error(
                    super::INVALID_SECURABLE_CLASS,
                    format!(
                        "`{text}` is not a securable class in SQL Server {}",
                        match self.sql_server_version {
                            tsql_model::SqlServerVersion::SqlServer2022 => "2022",
                            tsql_model::SqlServerVersion::SqlServer2025 => "2025",
                        }
                    ),
                    class_span,
                );
            }
            class = Some(Identifier {
                text,
                span: class_span,
            });
        }
        let name = self
            .parse_ddl_name("permission target")
            .unwrap_or_else(|| self.missing_name());
        let mut columns = Vec::new();
        if self.take_punctuation("(").is_some() {
            columns = self.parse_identifier_list()?;
            let _ = self.expect_punctuation(")");
        }
        let end = if columns.is_empty() {
            name.span.end
        } else {
            self.previous_span().end
        };
        Ok(PermissionTarget {
            class,
            span: Span::new(start, end).expect("permission target tokens preserve order"),
            name,
            columns,
        })
    }

    /// Counts the words of an explicit `class ::` prefix, if the target has one.
    fn permission_class_word_count(&self) -> Option<usize> {
        for count in 1..=MAX_SECURABLE_CLASS_WORDS {
            let word = self.tokens.get(self.position + count - 1)?;
            if !matches!(
                word.kind,
                tsql_model::TokenKind::Identifier | tsql_model::TokenKind::Keyword
            ) || ["TO", "FROM"]
                .iter()
                .any(|stop| word.text.eq_ignore_ascii_case(stop))
            {
                return None;
            }
            let next = self.tokens.get(self.position + count)?;
            if next.kind == tsql_model::TokenKind::Operator && next.text == "::" {
                return Some(count);
            }
        }
        None
    }

    fn is_supported_securable_class(&self, class: &str) -> bool {
        let normalized = class.to_ascii_uppercase();
        SECURABLE_CLASSES.contains(&normalized.as_str())
            || (normalized == "EXTERNAL MODEL"
                && self.sql_server_version == tsql_model::SqlServerVersion::SqlServer2025)
    }

    fn parse_clustered_modifier(&mut self) -> Option<bool> {
        if self.take_keyword("CLUSTERED").is_some() {
            Some(true)
        } else if self.take_keyword("NONCLUSTERED").is_some() {
            Some(false)
        } else {
            None
        }
    }

    #[allow(clippy::unnecessary_wraps)]
    fn parse_identifier_list(&mut self) -> Result<Vec<Identifier>, EngineError> {
        let mut values = Vec::new();
        loop {
            let Some(value) = self.take_identifier() else {
                self.expected_token("identifier", self.current().span);
                break;
            };
            values.push(value);
            if self.take_punctuation(",").is_none() {
                break;
            }
        }
        Ok(values)
    }

    #[allow(clippy::unnecessary_wraps)]
    fn parse_name_list(
        &mut self,
        description: &str,
        separator: &str,
    ) -> Result<Vec<Name>, EngineError> {
        let mut values = Vec::new();
        while let Some(value) = self.parse_ddl_name(description) {
            values.push(value);
            if self.take_punctuation(separator).is_none() {
                break;
            }
        }
        Ok(values)
    }

    pub(super) fn parse_ddl_name(&mut self, description: &str) -> Option<Name> {
        if self.at_keyword("IF") && self.peek_keyword(1, "EXISTS") {
            self.advance();
            self.advance();
        }
        let Some(first) = self.take_identifier_or_ddl_keyword() else {
            self.expected_token(description, self.current().span);
            return None;
        };
        let mut parts = vec![first];
        while self.take_punctuation(".").is_some() {
            let Some(part) = self.take_identifier_or_ddl_keyword() else {
                self.expected_token("identifier after `.`", self.current().span);
                break;
            };
            parts.push(part);
        }
        let start = parts[0].span.start;
        let end = parts.last().expect("name has a first part").span.end;
        Some(Name {
            parts,
            span: Span::new(start, end).expect("name tokens preserve order"),
        })
    }

    fn take_identifier_or_ddl_keyword(&mut self) -> Option<Identifier> {
        if !self.at_identifier() && !self.current_is_ddl_keyword() {
            return None;
        }
        let token = self.advance();
        Some(Identifier {
            text: token.text,
            span: token.span,
        })
    }

    fn current_is_ddl_keyword(&self) -> bool {
        self.current().kind == tsql_model::TokenKind::Keyword
    }

    pub(super) fn at_word(&self, word: &str) -> bool {
        let token = self.current();
        matches!(
            token.kind,
            tsql_model::TokenKind::Identifier | tsql_model::TokenKind::Keyword
        ) && token.text.eq_ignore_ascii_case(word)
    }

    fn peek_word(&self, offset: usize, word: &str) -> bool {
        self.tokens
            .get(self.position + offset)
            .is_some_and(|token| {
                matches!(
                    token.kind,
                    tsql_model::TokenKind::Identifier | tsql_model::TokenKind::Keyword
                ) && token.text.eq_ignore_ascii_case(word)
            })
    }

    fn at_operator(&self, operator: &str) -> bool {
        self.current().kind == tsql_model::TokenKind::Operator && self.current().text == operator
    }

    fn is_statement_boundary_for_ddl(&self) -> bool {
        self.at_end()
            || self.at_punctuation(";")
            || self.is_go_separator()
            || [
                "SELECT", "CREATE", "ALTER", "DROP", "GRANT", "DENY", "REVOKE",
            ]
            .iter()
            .any(|word| self.at_keyword(word))
    }

    pub(super) fn synchronize_parenthesized_item(&mut self) {
        while !self.at_end()
            && !self.at_punctuation(",")
            && !self.at_punctuation(")")
            && !self.is_go_separator()
        {
            self.advance();
        }
    }

    #[allow(clippy::unnecessary_wraps)]
    fn option_from_previous(&mut self, text: &str) -> Result<DdlOption, EngineError> {
        Ok(DdlOption {
            words: vec![Identifier {
                text: text.to_owned(),
                span: self.previous_span(),
            }],
            value: None,
            enabled: None,
            preceded_by_comma: false,
            parenthesized: false,
            nested: Vec::new(),
            span: self.previous_span(),
        })
    }

    fn parse_option_value(&mut self) -> Result<Option<Expression>, EngineError> {
        if self.take_keyword("ON").is_some() || self.take_keyword("OFF").is_some() {
            let span = self.previous_span();
            return Ok(Some(Expression::Name(Name {
                parts: vec![Identifier {
                    text: self.tokens[self.position.saturating_sub(1)].text.clone(),
                    span,
                }],
                span,
            })));
        }
        self.parse_scalar_expression(0)
    }

    fn missing_name(&self) -> Name {
        Name {
            parts: Vec::new(),
            span: self.current().span,
        }
    }

    fn missing_identifier(&self) -> Identifier {
        Identifier {
            text: String::new(),
            span: self.current().span,
        }
    }

    fn previous_span_text(&self) -> String {
        self.tokens[self.position.saturating_sub(1)].text.clone()
    }

    fn drop_if_exists_ahead(&self) -> bool {
        self.tokens[self.position..]
            .iter()
            .take(6)
            .any(|token| Self::is_keyword(token, "IF"))
            && self.tokens[self.position..]
                .iter()
                .skip(1)
                .take(6)
                .any(|token| Self::is_keyword(token, "EXISTS"))
    }

    fn take_drop_if_exists(&mut self) {
        if self.at_keyword("IF") && self.peek_keyword(1, "EXISTS") {
            self.advance();
            self.advance();
        }
    }
}

fn span_from(start: Span, end: Option<Span>) -> Span {
    Span::new(start.start, end.map_or(start.end, |span| span.end))
        .expect("definition spans preserve order")
}

trait SpanBetween {
    fn span_between(self, start: usize) -> Span;
}

impl SpanBetween for Span {
    fn span_between(self, start: usize) -> Span {
        Span::new(start, self.end).expect("span offsets preserve order")
    }
}

fn expression_is_word(expression: &Expression, word: &str) -> bool {
    matches!(expression, Expression::Name(name)
        if name.parts.len() == 1 && name.parts[0].text.eq_ignore_ascii_case(word))
}

fn plain_index_option(
    words: Vec<Identifier>,
    value: Option<Expression>,
    nested: Vec<DdlOption>,
    preceded_by_comma: bool,
    start: usize,
    end: usize,
) -> DdlOption {
    DdlOption {
        words,
        value,
        enabled: None,
        preceded_by_comma,
        parenthesized: true,
        nested,
        span: Span::new(start, end.max(start)).expect("index option tokens preserve order"),
    }
}
