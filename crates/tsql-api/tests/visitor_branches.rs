use tsql_api::{walk_script, AstVisitor};
use tsql_model::{
    Alias, Batch, CursorStatement, DdlAction, DdlObject, DdlStatement, Expression, FetchDirection,
    FromSource, FunctionCall, Identifier, IndexDefinition, JoinType, Literal, LiteralKind, Name,
    PivotOperator, SchemaDefinition, SchemaTransfer, Script, SelectItem, SelectStatement, Span,
    Statement, SynonymDefinition, ViewDefinition, WindowFrame, WindowFrameBound,
    WindowFrameDirection, WindowFrameUnit, WindowSpecification,
};

struct Noop;

impl AstVisitor for Noop {}

#[test]
#[allow(clippy::too_many_lines)]
fn visitor_covers_optional_window_and_source_shapes() {
    let span = Span::empty(1);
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
    let named = || FromSource::Named {
        name: name(),
        alias: None,
        hints: Vec::new(),
        span,
    };
    let function = |over: Option<WindowSpecification>| FunctionCall {
        name: name(),
        arguments: Vec::new(),
        all: false,
        distinct: false,
        over: over.map(Box::new),
        specialized_tokens: Box::new(Vec::new()),
        span,
    };
    let select = SelectStatement {
        items: vec![
            SelectItem {
                assignment: None,
                expression: Expression::Function(function(Some(WindowSpecification {
                    partition_by: Vec::new(),
                    order_by: Vec::new(),
                    rows: Some(WindowFrame {
                        unit: WindowFrameUnit::Rows,
                        start: WindowFrameBound::CurrentRow { span },
                        end: None,
                        span,
                    }),
                    span,
                }))),
                alias: Some(Alias {
                    name: identifier(),
                    explicit: false,
                    span,
                }),
                span,
            },
            SelectItem {
                assignment: None,
                expression: Expression::Function(function(Some(WindowSpecification {
                    partition_by: Vec::new(),
                    order_by: Vec::new(),
                    rows: Some(WindowFrame {
                        unit: WindowFrameUnit::Range,
                        start: WindowFrameBound::Unbounded {
                            direction: WindowFrameDirection::Preceding,
                            span,
                        },
                        end: Some(WindowFrameBound::CurrentRow { span }),
                        span,
                    }),
                    span,
                }))),
                alias: None,
                span,
            },
            SelectItem {
                assignment: None,
                expression: Expression::Function(function(None)),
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
        with_clause: None,
        modifier: None,
        top: None,
        into: None,
        from: vec![
            FromSource::Function {
                function: function(None),
                alias: None,
                schema: Vec::new(),
                span,
            },
            FromSource::Function {
                function: function(None),
                alias: Some(Alias {
                    name: identifier(),
                    explicit: true,
                    span,
                }),
                schema: Vec::new(),
                span,
            },
            FromSource::Join {
                left: Box::new(named()),
                join_type: JoinType::Cross,
                right: Box::new(named()),
                condition: None,
                span,
            },
            FromSource::Pivot {
                source: Box::new(named()),
                operator: PivotOperator::Pivot,
                aggregate: literal(),
                value: literal(),
                columns: vec![literal()],
                alias: None,
                span,
            },
            FromSource::Pivot {
                source: Box::new(named()),
                operator: PivotOperator::Unpivot,
                aggregate: literal(),
                value: literal(),
                columns: vec![literal()],
                alias: Some(Alias {
                    name: identifier(),
                    explicit: false,
                    span,
                }),
                span,
            },
        ],
        where_clause: None,
        group_by: Vec::new(),
        having: None,
        order_by: Vec::new(),
        offset_fetch: Some(tsql_model::OffsetFetch {
            offset: literal(),
            fetch: None,
            first: false,
            fetch_rows: true,
            span,
        }),
        for_clause: None,
        option: Vec::new(),
        set_operands: Vec::new(),
        span,
    };
    walk_script(
        &mut Noop,
        &Script {
            batches: vec![Batch {
                statements: vec![
                    Statement::Select(select),
                    Statement::Cursor(CursorStatement::Fetch {
                        direction: FetchDirection::Next,
                        offset: None,
                        global: false,
                        name: identifier(),
                        into: Vec::new(),
                        span,
                    }),
                    Statement::Ddl(DdlStatement {
                        action: DdlAction::Create,
                        object: DdlObject::Schema(SchemaDefinition {
                            name: name(),
                            authorization: None,
                            transfer: Some(SchemaTransfer {
                                class: None,
                                target: name(),
                                span,
                            }),
                            span,
                        }),
                        additional_names: Vec::new(),
                        if_exists: false,
                        span,
                    }),
                    Statement::Ddl(DdlStatement {
                        action: DdlAction::Drop,
                        object: DdlObject::Index(IndexDefinition {
                            name: identifier(),
                            table: None,
                            unique: false,
                            clustered: None,
                            columns: Vec::new(),
                            include: Vec::new(),
                            predicate: None,
                            options: Vec::new(),
                            drop_columns: Vec::new(),
                            operation: None,
                            span,
                        }),
                        additional_names: Vec::new(),
                        if_exists: false,
                        span,
                    }),
                    Statement::Ddl(DdlStatement {
                        action: DdlAction::Create,
                        object: DdlObject::Synonym(SynonymDefinition {
                            name: name(),
                            target: None,
                            span,
                        }),
                        additional_names: Vec::new(),
                        if_exists: false,
                        span,
                    }),
                    Statement::Ddl(DdlStatement {
                        action: DdlAction::Alter,
                        object: DdlObject::View(ViewDefinition {
                            name: name(),
                            columns: Vec::new(),
                            options: Vec::new(),
                            query: None,
                            span,
                        }),
                        additional_names: Vec::new(),
                        if_exists: false,
                        span,
                    }),
                ],
                separator: None,
                span,
            }],
            span,
        },
    );
}
