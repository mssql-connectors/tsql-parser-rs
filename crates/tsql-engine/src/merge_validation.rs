use tsql_model::{MergeAction, MergeMatchType, MergeWhenClause, Span};

pub(crate) fn validate_merge_whens(
    clauses: &[MergeWhenClause],
    mut report: impl FnMut(&'static str, &'static str, Span),
) {
    let mut matched = (None, false);
    let mut source = (None, false);
    let mut target_seen = false;
    for clause in clauses {
        let state = match clause.match_type {
            MergeMatchType::Matched => &mut matched,
            MergeMatchType::NotMatchedBySource => &mut source,
            MergeMatchType::NotMatchedByTarget => {
                if target_seen {
                    report(
                        "PARSER_MERGE_TOO_MANY_WHEN",
                        "MERGE permits only one WHEN NOT MATCHED BY TARGET clause",
                        clause.span,
                    );
                }
                target_seen = true;
                continue;
            }
        };
        match *state {
            (None, _) => state.0 = Some(clause),
            (Some(_), true) => report(
                "PARSER_MERGE_TOO_MANY_WHEN",
                "MERGE permits at most two WHEN clauses of this match type",
                clause.span,
            ),
            (Some(first), false) => {
                state.1 = true;
                if first.condition.is_none() {
                    report(
                        "PARSER_MERGE_FIRST_CONDITION_REQUIRED",
                        "the first of two MERGE WHEN clauses of this match type requires an AND condition",
                        first.span,
                    );
                }
                if matches!(
                    (&first.action, &clause.action),
                    (MergeAction::Update { .. }, MergeAction::Update { .. })
                        | (MergeAction::Delete { .. }, MergeAction::Delete { .. })
                ) {
                    report(
                        "PARSER_MERGE_DUPLICATE_ACTION",
                        "two MERGE WHEN clauses of this match type require one UPDATE and one DELETE",
                        clause.action.span(),
                    );
                }
            }
        }
    }
}
