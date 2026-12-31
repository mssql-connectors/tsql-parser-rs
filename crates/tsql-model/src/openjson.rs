use crate::{Alias, DataType, Expression, Identifier, Literal, Name, Span};

/// SQL Server `OPENJSON` rowset source.
///
/// The shape follows Microsoft `ScriptDom`'s `OpenJsonTableReference`: a source
/// only exists when the JSON input is present, and `columns` is empty exactly
/// when there is no `WITH` clause, because `WITH ()` is a syntax error. A
/// malformed `OPENJSON(...)` is therefore never represented by this type; the
/// parser reports a diagnostic and keeps a [`FromSource::Function`] named
/// `OPENJSON` instead, which generation rejects.
///
/// [`FromSource::Function`]: crate::FromSource::Function
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OpenJsonSource {
    /// Unquoted, single-part `OPENJSON` function identifier as written.
    pub name: Identifier,
    /// JSON input expression. The parser does not check its SQL type.
    pub json: Expression,
    /// Optional path expression, such as `'lax $.a'`, `N'$.a'` or a variable.
    pub path: Option<Expression>,
    /// `WITH` column definitions; empty when no `WITH` clause is present.
    pub columns: Vec<OpenJsonColumn>,
    /// Optional rowset alias. `OPENJSON` takes no alias column list.
    pub alias: Option<Alias>,
    /// Source extent from `OPENJSON` through the alias, when present.
    pub span: Span,
}

/// One column definition in an `OPENJSON ... WITH (...)` clause.
///
/// `AS JSON` is recorded for any `data_type`: SQL Server restricts it to
/// `nvarchar(max)` with a semantic error (13618) that neither `ScriptDom` nor
/// `PARSEONLY` reports, and quoted or schema-qualified type names cannot be
/// resolved without metadata, so the parser does not judge the type.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OpenJsonColumn {
    /// Output column identifier.
    pub name: Identifier,
    /// Declared SQL type.
    pub data_type: DataType,
    /// Optional `COLLATE` name following the type.
    pub collation: Option<Name>,
    /// Optional string-literal JSON path, kept with its exact spelling.
    pub path: Option<Literal>,
    /// Whether the column ends with `AS JSON`.
    pub as_json: bool,
    /// Source extent from the column name through its last token.
    pub span: Span,
}
