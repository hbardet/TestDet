//! GraphQL support: SDL schemas and variable-set validation.
//!
//! The schema is a local, owned subset of an SDL document — input objects,
//! enums and scalars — because that is all variable validation needs. The
//! parser's AST borrows its source, so nothing borrowed is stored.

pub mod schema;
pub mod variables;

pub use variables::{
    ProblemKind, QueryError, VariableDef, VariableProblem, validate_variables, variable_definitions,
};

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

/// A GraphQL type reference, as written in SDL or in a query's variable list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypeRef {
    /// A named type, e.g. `Int` or `Filter`.
    Named(String),
    /// `[Inner]`.
    List(Box<TypeRef>),
    /// `Inner!`.
    NonNull(Box<TypeRef>),
}

impl std::fmt::Display for TypeRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Named(name) => f.write_str(name),
            Self::List(inner) => write!(f, "[{inner}]"),
            Self::NonNull(inner) => write!(f, "{inner}!"),
        }
    }
}

/// One field of an input object.
#[derive(Debug, Clone)]
pub struct InputFieldDef {
    /// The field name.
    pub name: String,
    /// The declared type.
    pub ty: TypeRef,
    /// Whether the field declares a default value (and may therefore be absent).
    pub has_default: bool,
}

/// One input object type.
#[derive(Debug, Clone)]
pub struct InputTypeDef {
    /// The fields, in declaration order.
    pub fields: Vec<InputFieldDef>,
}

/// The compiled schema: input objects, enums and scalars, merged from one or
/// more SDL files.
#[derive(Debug, Clone, Default)]
pub struct GraphqlSchema {
    pub(crate) inputs: BTreeMap<String, InputTypeDef>,
    pub(crate) enums: BTreeMap<String, Vec<String>>,
    pub(crate) scalars: BTreeSet<String>,
    /// Where each declared name came from, for duplicate diagnostics.
    pub(crate) origins: BTreeMap<String, Option<PathBuf>>,
}

/// A schema file that could not be read, parsed or merged.
#[derive(Debug, Clone)]
pub struct SchemaError {
    /// The file the problem belongs to, when there is one.
    pub file: Option<PathBuf>,
    /// The human-readable reason.
    pub message: String,
}

impl std::fmt::Display for SchemaError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.file {
            Some(path) => write!(f, "{}: {}", path.display(), self.message),
            None => write!(f, "{}", self.message),
        }
    }
}

impl std::error::Error for SchemaError {}

/// The scalar type names GraphQL defines for every schema.
pub(crate) const BUILTIN_SCALARS: [&str; 5] = ["Int", "Float", "String", "Boolean", "ID"];
