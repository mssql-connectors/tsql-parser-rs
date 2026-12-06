use std::error::Error;
use std::fmt::{self, Display, Formatter};

use tsql_model::{Diagnostic, Dialect, Script, Source, Statement, Token};

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EngineError {
    Unsupported(&'static str),
    InvalidInput(String),
}

impl Display for EngineError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported(component) => write!(formatter, "unsupported: {component}"),
            Self::InvalidInput(message) => write!(formatter, "invalid input: {message}"),
        }
    }
}

impl Error for EngineError {}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LexOutput {
    pub tokens: Vec<Token>,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ParseOutput {
    pub script: Script,
    pub diagnostics: Vec<Diagnostic>,
}

pub trait Lexer: Send + Sync {
    fn name(&self) -> &'static str;

    /// Lexes a source with the selected dialect.
    ///
    /// # Errors
    ///
    /// Returns an error when the source cannot be processed or the implementation
    /// is not available.
    fn lex(&self, source: &Source, dialect: &Dialect) -> Result<LexOutput, EngineError>;
}

pub trait Parser: Send + Sync {
    fn name(&self) -> &'static str;

    /// Parses lexed input for a source and dialect.
    ///
    /// # Errors
    ///
    /// Returns an error for infrastructure failure or unsupported parser behavior.
    fn parse(
        &self,
        source: &Source,
        dialect: &Dialect,
        lexed: LexOutput,
    ) -> Result<ParseOutput, EngineError>;
}

pub trait Generator: Send + Sync {
    fn name(&self) -> &'static str;

    /// Generates SQL for a syntax tree and dialect.
    ///
    /// # Errors
    ///
    /// Returns an error when the dialect or syntax is unsupported.
    fn generate(&self, script: &Script, dialect: &Dialect) -> Result<String, EngineError>;
}

pub trait AstVisitor {
    fn visit_script(&mut self, _script: &Script) {}

    fn visit_statement(&mut self, _statement: &Statement) {}
}

pub fn walk_script(visitor: &mut dyn AstVisitor, script: &Script) {
    visitor.visit_script(script);
    for statement in &script.statements {
        visitor.visit_statement(statement);
    }
}

#[cfg(test)]
mod tests {
    use tsql_model::Script;

    use super::{walk_script, AstVisitor};

    #[derive(Default)]
    struct Counter {
        scripts: usize,
        statements: usize,
    }

    impl AstVisitor for Counter {
        fn visit_script(&mut self, _script: &Script) {
            self.scripts += 1;
        }

        fn visit_statement(&mut self, _statement: &tsql_model::Statement) {
            self.statements += 1;
        }
    }

    #[test]
    fn visitor_walks_the_root_before_children() {
        let mut counter = Counter::default();
        walk_script(&mut counter, &Script::empty());
        assert_eq!(counter.scripts, 1);
        assert_eq!(counter.statements, 0);
    }
}
