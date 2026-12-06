use tsql_api::{EngineError, ParseOutput};
use tsql_model::{DiagnosticSeverity, Dialect, Source, Span};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ComparisonCase {
    pub id: String,
    pub source: Source,
    pub dialect: Dialect,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TokenFingerprint {
    pub kind: String,
    pub text: String,
    pub span: Span,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DiagnosticFingerprint {
    pub severity: DiagnosticSeverity,
    pub code: String,
    pub span: Option<Span>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NormalizedObservation {
    pub tokens: Vec<TokenFingerprint>,
    pub statements: Vec<String>,
    pub diagnostics: Vec<DiagnosticFingerprint>,
}

impl NormalizedObservation {
    #[must_use]
    pub fn from_parse(output: &ParseOutput, tokens: Vec<TokenFingerprint>) -> Self {
        Self {
            tokens,
            statements: output
                .script
                .statements
                .iter()
                .map(|statement| format!("{statement:?}"))
                .collect(),
            diagnostics: output
                .diagnostics
                .iter()
                .map(|diagnostic| DiagnosticFingerprint {
                    severity: diagnostic.severity,
                    code: diagnostic.code.clone(),
                    span: diagnostic.span,
                })
                .collect(),
        }
    }
}

pub trait Observer: Send + Sync {
    fn name(&self) -> &'static str;

    /// Produces a normalized observation for one comparison case.
    ///
    /// # Errors
    ///
    /// Returns an error when the observer cannot run or is not configured.
    fn observe(&self, case: &ComparisonCase) -> Result<NormalizedObservation, EngineError>;
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ComparisonOutcome {
    Match,
    Mismatch {
        subject: String,
        oracle: String,
        left: NormalizedObservation,
        right: NormalizedObservation,
    },
}

pub struct DifferentialHarness<S, O> {
    subject: S,
    oracle: O,
}

impl<S: Observer, O: Observer> DifferentialHarness<S, O> {
    #[must_use]
    pub const fn new(subject: S, oracle: O) -> Self {
        Self { subject, oracle }
    }

    /// Compares normalized subject and oracle observations.
    ///
    /// # Errors
    ///
    /// Returns an error from either observer; it never converts a missing oracle
    /// into a successful mismatch.
    pub fn compare(&self, case: &ComparisonCase) -> Result<ComparisonOutcome, EngineError> {
        let left = self.subject.observe(case)?;
        let right = self.oracle.observe(case)?;

        if left == right {
            Ok(ComparisonOutcome::Match)
        } else {
            Ok(ComparisonOutcome::Mismatch {
                subject: self.subject.name().to_owned(),
                oracle: self.oracle.name().to_owned(),
                left,
                right,
            })
        }
    }
}

pub struct UnavailableOracle;

impl Observer for UnavailableOracle {
    fn name(&self) -> &'static str {
        "unavailable-oracle"
    }

    fn observe(&self, _case: &ComparisonCase) -> Result<NormalizedObservation, EngineError> {
        Err(EngineError::Unsupported("differential oracle"))
    }
}

#[cfg(test)]
mod tests {
    use tsql_api::EngineError;
    use tsql_model::{Dialect, Source, SqlServerVersion};

    use super::{
        ComparisonCase, ComparisonOutcome, DifferentialHarness, NormalizedObservation, Observer,
        UnavailableOracle,
    };

    struct StaticObserver {
        name: &'static str,
        matches: bool,
    }

    impl Observer for StaticObserver {
        fn name(&self) -> &'static str {
            self.name
        }

        fn observe(&self, _case: &ComparisonCase) -> Result<NormalizedObservation, EngineError> {
            Ok(NormalizedObservation {
                tokens: Vec::new(),
                statements: if self.matches {
                    vec!["statement".to_owned()]
                } else {
                    vec!["other".to_owned()]
                },
                diagnostics: Vec::new(),
            })
        }
    }

    fn case() -> ComparisonCase {
        ComparisonCase {
            id: "smoke".to_owned(),
            source: Source::new("smoke", "smoke.sql", "SELECT 1;"),
            dialect: Dialect::sql_server(SqlServerVersion::SqlServer2025),
        }
    }

    #[test]
    fn harness_reports_normalized_matches() {
        let harness = DifferentialHarness::new(
            StaticObserver {
                name: "subject",
                matches: true,
            },
            StaticObserver {
                name: "oracle",
                matches: true,
            },
        );
        assert_eq!(
            harness.compare(&case()).expect("comparison should run"),
            ComparisonOutcome::Match
        );
    }

    #[test]
    fn harness_preserves_both_sides_of_a_mismatch() {
        let harness = DifferentialHarness::new(
            StaticObserver {
                name: "subject",
                matches: false,
            },
            StaticObserver {
                name: "oracle",
                matches: true,
            },
        );
        assert!(matches!(
            harness.compare(&case()).expect("comparison should run"),
            ComparisonOutcome::Mismatch { .. }
        ));
    }

    #[test]
    fn unavailable_oracle_returns_an_explicit_error() {
        let error = UnavailableOracle
            .observe(&case())
            .expect_err("there is no configured external oracle");
        assert_eq!(error, EngineError::Unsupported("differential oracle"));
    }
}
