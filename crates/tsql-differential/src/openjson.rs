use serde::{Deserialize, Serialize};

use crate::{
    AliasFingerprint, DataTypeFingerprint, ExpressionFingerprint, IdentifierFingerprint,
    NameFingerprint, SpanFingerprint,
};

/// Normalized typed `OPENJSON` rowset source.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OpenJsonFingerprint {
    /// Function identifier as written.
    pub name: IdentifierFingerprint,
    /// JSON input expression.
    pub json: ExpressionFingerprint,
    /// Optional path expression.
    pub path: Option<ExpressionFingerprint>,
    /// `WITH` columns; empty means no `WITH` clause.
    pub columns: Vec<OpenJsonColumnFingerprint>,
    /// Optional rowset alias.
    pub alias: Option<AliasFingerprint>,
    /// Source extent through the alias.
    pub span: SpanFingerprint,
}

impl From<&tsql_model::OpenJsonSource> for OpenJsonFingerprint {
    fn from(source: &tsql_model::OpenJsonSource) -> Self {
        Self {
            name: (&source.name).into(),
            json: (&source.json).into(),
            path: source.path.as_ref().map(ExpressionFingerprint::from),
            columns: source
                .columns
                .iter()
                .map(OpenJsonColumnFingerprint::from)
                .collect(),
            alias: source.alias.as_ref().map(AliasFingerprint::from),
            span: source.span.into(),
        }
    }
}

/// Normalized column definition in an `OPENJSON ... WITH` clause.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OpenJsonColumnFingerprint {
    /// Output column identifier.
    pub name: IdentifierFingerprint,
    /// SQL output type.
    pub data_type: DataTypeFingerprint,
    /// Optional collation name.
    pub collation: Option<NameFingerprint>,
    /// Exact path literal text and span.
    pub path: Option<OpenJsonPathFingerprint>,
    /// Whether `AS JSON` fragment mode is enabled.
    pub as_json: bool,
    /// Source extent of the column definition.
    pub span: SpanFingerprint,
}

impl From<&tsql_model::OpenJsonColumn> for OpenJsonColumnFingerprint {
    fn from(column: &tsql_model::OpenJsonColumn) -> Self {
        Self {
            name: (&column.name).into(),
            data_type: (&column.data_type).into(),
            collation: column.collation.as_ref().map(NameFingerprint::from),
            path: column.path.as_ref().map(OpenJsonPathFingerprint::from),
            as_json: column.as_json,
            span: column.span.into(),
        }
    }
}

/// Exact string-literal path used by an `OPENJSON` column.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OpenJsonPathFingerprint {
    /// Original string token spelling, including quote escaping.
    pub text: String,
    /// Source span of the string token.
    pub span: SpanFingerprint,
}

impl From<&tsql_model::Literal> for OpenJsonPathFingerprint {
    fn from(path: &tsql_model::Literal) -> Self {
        Self {
            text: path.text.clone(),
            span: path.span.into(),
        }
    }
}
