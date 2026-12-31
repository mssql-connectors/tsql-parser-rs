//! `Clone`, `PartialEq` and `Drop` for [`Expression`] that stay safe on trees
//! whose depth comes from untrusted input.
//!
//! A derive recurses once per level on the caller's stack. Left-associative
//! operator chains are built by a loop in the parser, so their depth is not
//! bounded by the parser's nesting limit and a derived `Drop` or `Clone`
//! overflows a default thread stack on a long chain.
//!
//! * `Drop` detaches child expressions into an explicit work list, so it never
//!   recurses through expression children. Only `SelectStatement` boundaries
//!   still recurse, and the parser bounds subquery nesting.
//! * `Clone` and `PartialEq` recurse through [`stack::guarded`], which moves to
//!   a fresh stack segment only when the current one is nearly consumed.

use std::mem;

use crate::stack::guarded;
use crate::{
    Expression, FullTextTarget, FunctionCall, InValues, JsonConstructorValues, Literal,
    LiteralKind, Name, Span, WindowFrameBound,
};

fn placeholder() -> Expression {
    Expression::Literal(Literal {
        kind: LiteralKind::Null,
        text: String::new(),
        span: Span::empty(0),
    })
}

fn detach(child: &mut Expression) -> Expression {
    mem::replace(child, placeholder())
}

fn detach_option(child: &mut Option<Box<Expression>>) -> Option<Expression> {
    child.take().map(|boxed| *boxed)
}

impl Expression {
    #[allow(clippy::too_many_lines)]
    fn detach_children(&mut self, out: &mut Vec<Self>) {
        match self {
            Self::Literal(_)
            | Self::Name(_)
            | Self::Variable { .. }
            | Self::Wildcard { .. }
            | Self::Exists { .. }
            | Self::Subquery { .. }
            | Self::Match { .. } => {}
            Self::Unary { operand, .. } => out.push(detach(operand)),
            Self::Parenthesized { expression, .. } | Self::Collate { expression, .. } => {
                out.push(detach(expression));
            }
            Self::Binary { left, right, .. } | Self::IsDistinctFrom { left, right, .. } => {
                out.push(detach(left));
                out.push(detach(right));
            }
            Self::Is {
                expression, value, ..
            } => {
                out.push(detach(expression));
                out.push(detach(value));
            }
            Self::AtTimeZone {
                expression,
                time_zone,
                ..
            } => {
                out.push(detach(expression));
                out.push(detach(time_zone));
            }
            Self::Between {
                expression,
                lower,
                upper,
                ..
            } => {
                out.push(detach(expression));
                out.push(detach(lower));
                out.push(detach(upper));
            }
            Self::Like {
                expression,
                pattern,
                escape,
                ..
            } => {
                out.push(detach(expression));
                out.push(detach(pattern));
                out.extend(detach_option(escape));
            }
            Self::In {
                expression, values, ..
            } => {
                out.push(detach(expression));
                if let InValues::Expressions(values) = values {
                    out.append(values);
                }
            }
            Self::Case {
                operand,
                branches,
                else_result,
                ..
            } => {
                out.extend(detach_option(operand));
                for branch in mem::take(branches) {
                    out.push(branch.condition);
                    out.push(branch.result);
                }
                out.extend(detach_option(else_result));
            }
            Self::Cast(cast) => {
                out.push(detach(&mut cast.expression));
                out.extend(detach_option(&mut cast.style));
                out.append(&mut cast.data_type.arguments);
            }
            Self::Function(function) => {
                out.append(&mut function.arguments);
                if let Some(window) = function.over.as_deref_mut() {
                    out.append(&mut window.partition_by);
                    out.extend(
                        mem::take(&mut window.order_by)
                            .into_iter()
                            .map(|item| item.expression),
                    );
                    if let Some(frame) = window.rows.take() {
                        for bound in [Some(frame.start), frame.end].into_iter().flatten() {
                            if let WindowFrameBound::Offset { expression, .. } = bound {
                                out.push(*expression);
                            }
                        }
                    }
                }
            }
            Self::JsonConstructor(constructor) => match &mut constructor.values {
                JsonConstructorValues::Array(values) => out.append(values),
                JsonConstructorValues::Object(pairs) => {
                    for (key, value) in mem::take(pairs) {
                        out.push(key);
                        out.push(value);
                    }
                }
            },
            Self::FullTextPredicate(predicate) => {
                if let FullTextTarget::Property { property, .. } = &mut predicate.target {
                    out.push(detach(property));
                }
                out.push(detach(&mut predicate.search));
                out.extend(detach_option(&mut predicate.language));
            }
        }
    }
}

impl Expression {
    /// Moves the function call out of a [`Self::Function`] expression, leaving
    /// an empty function call behind. Returns `None` for any other variant.
    ///
    /// Needed because `Expression` implements `Drop`, so its fields cannot be
    /// moved out by pattern matching.
    pub fn take_function(&mut self) -> Option<FunctionCall> {
        let Self::Function(function) = self else {
            return None;
        };
        let empty = FunctionCall {
            name: Name {
                parts: Vec::new(),
                span: Span::empty(0),
            },
            arguments: Vec::new(),
            all: false,
            distinct: false,
            over: None,
            specialized_tokens: Box::default(),
            span: Span::empty(0),
        };
        Some(mem::replace(function, empty))
    }
}

impl Drop for Expression {
    fn drop(&mut self) {
        let mut pending = Vec::new();
        self.detach_children(&mut pending);
        while let Some(mut next) = pending.pop() {
            next.detach_children(&mut pending);
        }
    }
}

impl Clone for Expression {
    fn clone(&self) -> Self {
        guarded(|| self.clone_node())
    }
}

impl Expression {
    #[allow(clippy::too_many_lines)]
    fn clone_node(&self) -> Self {
        match self {
            Self::Literal(literal) => Self::Literal(literal.clone()),
            Self::Name(name) => Self::Name(name.clone()),
            Self::Variable { text, span } => Self::Variable {
                text: text.clone(),
                span: *span,
            },
            Self::Wildcard { qualifier, span } => Self::Wildcard {
                qualifier: qualifier.clone(),
                span: *span,
            },
            Self::Unary {
                operator,
                operand,
                span,
            } => Self::Unary {
                operator: *operator,
                operand: operand.clone(),
                span: *span,
            },
            Self::Binary {
                left,
                operator,
                right,
                span,
            } => Self::Binary {
                left: left.clone(),
                operator: *operator,
                right: right.clone(),
                span: *span,
            },
            Self::Parenthesized { expression, span } => Self::Parenthesized {
                expression: expression.clone(),
                span: *span,
            },
            Self::Function(function) => Self::Function(function.clone()),
            Self::JsonConstructor(constructor) => Self::JsonConstructor(constructor.clone()),
            Self::FullTextPredicate(predicate) => Self::FullTextPredicate(predicate.clone()),
            Self::Case {
                operand,
                branches,
                else_result,
                span,
            } => Self::Case {
                operand: operand.clone(),
                branches: branches.clone(),
                else_result: else_result.clone(),
                span: *span,
            },
            Self::Cast(cast) => Self::Cast(cast.clone()),
            Self::Is {
                expression,
                not,
                value,
                span,
            } => Self::Is {
                expression: expression.clone(),
                not: *not,
                value: value.clone(),
                span: *span,
            },
            Self::IsDistinctFrom {
                left,
                not,
                right,
                span,
            } => Self::IsDistinctFrom {
                left: left.clone(),
                not: *not,
                right: right.clone(),
                span: *span,
            },
            Self::In {
                expression,
                not,
                values,
                span,
            } => Self::In {
                expression: expression.clone(),
                not: *not,
                values: values.clone(),
                span: *span,
            },
            Self::Between {
                expression,
                not,
                lower,
                upper,
                span,
            } => Self::Between {
                expression: expression.clone(),
                not: *not,
                lower: lower.clone(),
                upper: upper.clone(),
                span: *span,
            },
            Self::Like {
                expression,
                not,
                pattern,
                escape,
                span,
            } => Self::Like {
                expression: expression.clone(),
                not: *not,
                pattern: pattern.clone(),
                escape: escape.clone(),
                span: *span,
            },
            Self::Exists { query, not, span } => Self::Exists {
                query: query.clone(),
                not: *not,
                span: *span,
            },
            Self::Collate {
                expression,
                collation,
                span,
            } => Self::Collate {
                expression: expression.clone(),
                collation: collation.clone(),
                span: *span,
            },
            Self::AtTimeZone {
                expression,
                time_zone,
                span,
            } => Self::AtTimeZone {
                expression: expression.clone(),
                time_zone: time_zone.clone(),
                span: *span,
            },
            Self::Subquery { query, span } => Self::Subquery {
                query: query.clone(),
                span: *span,
            },
            Self::Match { tokens, span } => Self::Match {
                tokens: tokens.clone(),
                span: *span,
            },
        }
    }

    #[allow(clippy::too_many_lines)]
    fn eq_node(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Literal(a), Self::Literal(b)) => a == b,
            (Self::Name(a), Self::Name(b)) => a == b,
            (Self::Variable { text: a, span: x }, Self::Variable { text: b, span: y }) => {
                a == b && x == y
            }
            (
                Self::Wildcard {
                    qualifier: a,
                    span: x,
                },
                Self::Wildcard {
                    qualifier: b,
                    span: y,
                },
            ) => a == b && x == y,
            (
                Self::Unary {
                    operator: o1,
                    operand: a,
                    span: x,
                },
                Self::Unary {
                    operator: o2,
                    operand: b,
                    span: y,
                },
            ) => o1 == o2 && x == y && a == b,
            (
                Self::Binary {
                    left: l1,
                    operator: o1,
                    right: r1,
                    span: x,
                },
                Self::Binary {
                    left: l2,
                    operator: o2,
                    right: r2,
                    span: y,
                },
            ) => o1 == o2 && x == y && l1 == l2 && r1 == r2,
            (
                Self::Parenthesized {
                    expression: a,
                    span: x,
                },
                Self::Parenthesized {
                    expression: b,
                    span: y,
                },
            ) => x == y && a == b,
            (Self::Function(a), Self::Function(b)) => a == b,
            (Self::JsonConstructor(a), Self::JsonConstructor(b)) => a == b,
            (Self::FullTextPredicate(a), Self::FullTextPredicate(b)) => a == b,
            (
                Self::Case {
                    operand: o1,
                    branches: b1,
                    else_result: e1,
                    span: x,
                },
                Self::Case {
                    operand: o2,
                    branches: b2,
                    else_result: e2,
                    span: y,
                },
            ) => x == y && o1 == o2 && b1 == b2 && e1 == e2,
            (Self::Cast(a), Self::Cast(b)) => a == b,
            (
                Self::Is {
                    expression: a1,
                    not: n1,
                    value: v1,
                    span: x,
                },
                Self::Is {
                    expression: a2,
                    not: n2,
                    value: v2,
                    span: y,
                },
            ) => n1 == n2 && x == y && a1 == a2 && v1 == v2,
            (
                Self::IsDistinctFrom {
                    left: l1,
                    not: n1,
                    right: r1,
                    span: x,
                },
                Self::IsDistinctFrom {
                    left: l2,
                    not: n2,
                    right: r2,
                    span: y,
                },
            ) => n1 == n2 && x == y && l1 == l2 && r1 == r2,
            (
                Self::In {
                    expression: a1,
                    not: n1,
                    values: v1,
                    span: x,
                },
                Self::In {
                    expression: a2,
                    not: n2,
                    values: v2,
                    span: y,
                },
            ) => n1 == n2 && x == y && a1 == a2 && v1 == v2,
            (
                Self::Between {
                    expression: a1,
                    not: n1,
                    lower: l1,
                    upper: u1,
                    span: x,
                },
                Self::Between {
                    expression: a2,
                    not: n2,
                    lower: l2,
                    upper: u2,
                    span: y,
                },
            ) => n1 == n2 && x == y && a1 == a2 && l1 == l2 && u1 == u2,
            (
                Self::Like {
                    expression: a1,
                    not: n1,
                    pattern: p1,
                    escape: e1,
                    span: x,
                },
                Self::Like {
                    expression: a2,
                    not: n2,
                    pattern: p2,
                    escape: e2,
                    span: y,
                },
            ) => n1 == n2 && x == y && a1 == a2 && p1 == p2 && e1 == e2,
            (
                Self::Exists {
                    query: q1,
                    not: n1,
                    span: x,
                },
                Self::Exists {
                    query: q2,
                    not: n2,
                    span: y,
                },
            ) => n1 == n2 && x == y && q1 == q2,
            (
                Self::Collate {
                    expression: a1,
                    collation: c1,
                    span: x,
                },
                Self::Collate {
                    expression: a2,
                    collation: c2,
                    span: y,
                },
            ) => x == y && c1 == c2 && a1 == a2,
            (
                Self::AtTimeZone {
                    expression: a1,
                    time_zone: z1,
                    span: x,
                },
                Self::AtTimeZone {
                    expression: a2,
                    time_zone: z2,
                    span: y,
                },
            ) => x == y && a1 == a2 && z1 == z2,
            (Self::Subquery { query: q1, span: x }, Self::Subquery { query: q2, span: y }) => {
                x == y && q1 == q2
            }
            (
                Self::Match {
                    tokens: t1,
                    span: x,
                },
                Self::Match {
                    tokens: t2,
                    span: y,
                },
            ) => x == y && t1 == t2,
            _ => false,
        }
    }
}

impl PartialEq for Expression {
    fn eq(&self, other: &Self) -> bool {
        guarded(|| self.eq_node(other))
    }
}

impl Eq for Expression {}
