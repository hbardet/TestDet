//! Query variable definitions and strict variable-set validation.
//!
//! Validation is deliberately strict (GraphQL input coercion, not lenient
//! JSON): an `Int` must fit in 32 bits, a list accepts a single item, an `ID`
//! accepts a string or an integer, and a template value (`{{...}}`) is skipped
//! because it is only resolvable at send time.

use std::collections::{BTreeMap, BTreeSet};

use graphql_parser::query::{
    Definition, OperationDefinition, Type, VariableDefinition, parse_query,
};

use super::{GraphqlSchema, TypeRef};

/// One variable declared by an operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VariableDef {
    /// The variable name, without `$`.
    pub name: String,
    /// The declared type.
    pub ty: TypeRef,
    /// Whether the declaration carries a default value.
    pub has_default: bool,
}

/// Why a query's variable definitions could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueryError {
    /// The query is not valid GraphQL.
    Parse(String),
    /// The query has no operation (or none with the requested name).
    NoOperation,
    /// The query has several operations and no `operationName` selects one.
    Ambiguous,
}

/// The category of a [`VariableProblem`], which picks the diagnostic code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProblemKind {
    /// A variable (or input field) the operation/schema does not declare.
    Unknown,
    /// A required variable (or input field) is absent or null.
    Missing,
    /// A value has the wrong type for its declaration.
    Type,
}

/// One variable-set problem, located by path.
#[derive(Debug, Clone, PartialEq)]
pub struct VariableProblem {
    /// The kind, which decides the diagnostic code.
    pub kind: ProblemKind,
    /// The top-level variable the problem belongs to.
    pub variable: Option<String>,
    /// The path inside the variable set, e.g. `["filter", "limit"]`.
    pub path: Vec<String>,
    /// A human-readable description.
    pub message: String,
    /// An optional hint (enum values, for instance).
    pub hint: Option<String>,
}

/// Read the variable definitions of the selected operation.
pub fn variable_definitions(
    query: &str,
    operation_name: Option<&str>,
) -> Result<Vec<VariableDef>, QueryError> {
    let document =
        parse_query::<String>(query).map_err(|error| QueryError::Parse(error.to_string()))?;
    let mut operations = document
        .definitions
        .iter()
        .filter_map(|definition| match definition {
            Definition::Operation(operation) => Some(operation),
            _ => None,
        });

    let selected = match operation_name {
        Some(name) => operations.find(|operation| name_of(operation) == Some(name)),
        None => {
            let first = operations.next();
            if operations.next().is_some() {
                return Err(QueryError::Ambiguous);
            }
            first
        }
    };
    let Some(operation) = selected else {
        return Err(QueryError::NoOperation);
    };
    Ok(variables_of(operation))
}

/// The `operationName` of a definition, if it has one.
fn name_of<'a>(operation: &'a OperationDefinition<'a, String>) -> Option<&'a str> {
    match operation {
        OperationDefinition::Query(operation) => operation.name.as_deref(),
        OperationDefinition::Mutation(operation) => operation.name.as_deref(),
        OperationDefinition::Subscription(operation) => operation.name.as_deref(),
        OperationDefinition::SelectionSet(_) => None,
    }
}

/// The variable declarations of a definition.
fn variables_of(operation: &OperationDefinition<'_, String>) -> Vec<VariableDef> {
    let definitions: &[VariableDefinition<'_, String>] = match operation {
        OperationDefinition::Query(operation) => &operation.variable_definitions,
        OperationDefinition::Mutation(operation) => &operation.variable_definitions,
        OperationDefinition::Subscription(operation) => &operation.variable_definitions,
        OperationDefinition::SelectionSet(_) => &[],
    };
    definitions
        .iter()
        .map(|definition| VariableDef {
            name: definition.name.clone(),
            ty: type_ref(&definition.var_type),
            has_default: definition.default_value.is_some(),
        })
        .collect()
}

/// Convert a parsed query type to the shared [`TypeRef`].
fn type_ref(ty: &Type<'_, String>) -> TypeRef {
    match ty {
        Type::NamedType(name) => TypeRef::Named(name.clone()),
        Type::ListType(inner) => TypeRef::List(Box::new(type_ref(inner))),
        Type::NonNullType(inner) => TypeRef::NonNull(Box::new(type_ref(inner))),
    }
}

/// Check a variable set against the operation's declarations and the schema.
///
/// Problems are sorted by path, so output is deterministic.
pub fn validate_variables(
    schema: &GraphqlSchema,
    defs: &[VariableDef],
    values: &BTreeMap<String, serde_json::Value>,
) -> Vec<VariableProblem> {
    let mut out = Vec::new();
    let known: BTreeSet<&str> = defs.iter().map(|def| def.name.as_str()).collect();

    for name in values.keys() {
        if !known.contains(name.as_str()) {
            out.push(VariableProblem {
                kind: ProblemKind::Unknown,
                variable: Some(name.clone()),
                path: vec![name.clone()],
                message: format!("variable `${name}` is not defined by the operation"),
                hint: None,
            });
        }
    }

    for def in defs {
        match values.get(&def.name) {
            None => {
                if matches!(def.ty, TypeRef::NonNull(_)) && !def.has_default {
                    out.push(missing(def));
                }
            }
            Some(value) => {
                let mut path = vec![def.name.clone()];
                check_type(schema, &def.ty, value, &def.name, &mut path, &mut out);
            }
        }
    }

    out.sort_by(|left, right| left.path.cmp(&right.path));
    out
}

/// Recurse into one type reference.
fn check_type(
    schema: &GraphqlSchema,
    ty: &TypeRef,
    value: &serde_json::Value,
    variable: &str,
    path: &mut Vec<String>,
    out: &mut Vec<VariableProblem>,
) {
    if contains_template(value) {
        return;
    }
    // A null is legal in every nullable position: only `NonNull` rejects it.
    if value.is_null() && !matches!(ty, TypeRef::NonNull(_)) {
        return;
    }
    match ty {
        TypeRef::NonNull(inner) => {
            if value.is_null() {
                out.push(VariableProblem {
                    kind: ProblemKind::Missing,
                    variable: Some(variable.to_string()),
                    path: path.clone(),
                    message: format!("`{}` must not be null", path.join(".")),
                    hint: None,
                });
            } else {
                check_type(schema, inner, value, variable, path, out);
            }
        }
        TypeRef::List(inner) => {
            if let serde_json::Value::Array(items) = value {
                for (index, item) in items.iter().enumerate() {
                    path.push(index.to_string());
                    check_type(schema, inner, item, variable, path, out);
                    path.pop();
                }
            } else {
                check_type(schema, inner, value, variable, path, out);
            }
        }
        TypeRef::Named(name) => check_named(schema, ty, name, value, variable, path, out),
    }
}

/// Check a value against a named type.
fn check_named(
    schema: &GraphqlSchema,
    declared: &TypeRef,
    name: &str,
    value: &serde_json::Value,
    variable: &str,
    path: &mut Vec<String>,
    out: &mut Vec<VariableProblem>,
) {
    let matches = match name {
        "Int" => value.as_i64().is_some_and(|n| i32::try_from(n).is_ok()),
        "Float" => value.is_number(),
        "String" => value.is_string(),
        "Boolean" => value.is_boolean(),
        "ID" => value.is_string() || value.as_i64().is_some() || value.as_u64().is_some(),
        _ => {
            if schema.enum_values(name).is_some() {
                check_enum(schema, name, value, variable, path, out);
            } else if schema.input_type(name).is_some() {
                check_object(schema, name, value, variable, path, out);
            } else if !schema.is_scalar(name) {
                out.push(VariableProblem {
                    kind: ProblemKind::Type,
                    variable: Some(variable.to_string()),
                    path: path.clone(),
                    message: format!("unknown type `{name}` in the schema"),
                    hint: None,
                });
            }
            return;
        }
    };
    if !matches {
        out.push(VariableProblem {
            kind: ProblemKind::Type,
            variable: Some(variable.to_string()),
            path: path.clone(),
            message: format!("expected `{declared}`, found {}", kind_of(value)),
            hint: None,
        });
    }
}

/// Check an enum value against its declared values.
fn check_enum(
    schema: &GraphqlSchema,
    name: &str,
    value: &serde_json::Value,
    variable: &str,
    path: &[String],
    out: &mut Vec<VariableProblem>,
) {
    let values = schema.enum_values(name).unwrap_or_default();
    if value
        .as_str()
        .is_some_and(|text| values.iter().any(|candidate| candidate == text))
    {
        return;
    }
    out.push(VariableProblem {
        kind: ProblemKind::Type,
        variable: Some(variable.to_string()),
        path: path.to_vec(),
        message: format!(
            "expected a `{name}` enum value, found {kind}",
            kind = kind_of(value)
        ),
        hint: Some(format!("one of: {}", values.join(", "))),
    });
}

/// Check an object against an input type's fields.
fn check_object(
    schema: &GraphqlSchema,
    name: &str,
    value: &serde_json::Value,
    variable: &str,
    path: &mut Vec<String>,
    out: &mut Vec<VariableProblem>,
) {
    let Some(object) = value.as_object() else {
        out.push(VariableProblem {
            kind: ProblemKind::Type,
            variable: Some(variable.to_string()),
            path: path.clone(),
            message: format!(
                "expected an object for input `{name}`, found {kind}",
                kind = kind_of(value)
            ),
            hint: None,
        });
        return;
    };
    let Some(definition) = schema.input_type(name) else {
        return;
    };

    for (key, field_value) in object {
        path.push(key.clone());
        match definition.fields.iter().find(|field| &field.name == key) {
            Some(field) => check_type(schema, &field.ty, field_value, variable, path, out),
            None => out.push(VariableProblem {
                kind: ProblemKind::Unknown,
                variable: Some(variable.to_string()),
                path: path.clone(),
                message: format!("field `{key}` is not defined on input `{name}`"),
                hint: Some(format!(
                    "fields: {}",
                    definition
                        .fields
                        .iter()
                        .map(|field| field.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                )),
            }),
        }
        path.pop();
    }

    for field in &definition.fields {
        let required = matches!(field.ty, TypeRef::NonNull(_)) && !field.has_default;
        if required && !object.contains_key(&field.name) {
            path.push(field.name.clone());
            out.push(VariableProblem {
                kind: ProblemKind::Missing,
                variable: Some(variable.to_string()),
                path: path.clone(),
                message: format!("field `{}` is required on input `{name}`", field.name),
                hint: None,
            });
            path.pop();
        }
    }
}

/// A required top-level variable is absent.
fn missing(def: &VariableDef) -> VariableProblem {
    VariableProblem {
        kind: ProblemKind::Missing,
        variable: Some(def.name.clone()),
        path: vec![def.name.clone()],
        message: format!("variable `${}` is required", def.name),
        hint: None,
    }
}

/// Whether a JSON value contains a `{{...}}` template anywhere in its subtree.
fn contains_template(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::String(text) => text.contains("{{"),
        serde_json::Value::Array(items) => items.iter().any(contains_template),
        serde_json::Value::Object(map) => map.values().any(contains_template),
        _ => false,
    }
}

/// A short name for the JSON kind of a value, for messages.
fn kind_of(value: &serde_json::Value) -> &'static str {
    match value {
        serde_json::Value::Null => "null",
        serde_json::Value::Bool(_) => "a boolean",
        serde_json::Value::Number(_) => "a number",
        serde_json::Value::String(_) => "a string",
        serde_json::Value::Array(_) => "an array",
        serde_json::Value::Object(_) => "an object",
    }
}
