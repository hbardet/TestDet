//! Tests for query variable definitions and strict validation against a schema.

use std::collections::BTreeMap;

use serde_json::json;
use testdet_core::graphql::{
    GraphqlSchema, QueryError, VariableProblem, validate_variables, variable_definitions,
};

const SCHEMA: &str = r#"
    input Filter { tag: String! limit: Int page: Int! = 1 }
    input Nested { inner: Filter! }
    enum Role { ADMIN USER }
    scalar DateTime
"#;

fn schema() -> GraphqlSchema {
    GraphqlSchema::from_sdl(SCHEMA).unwrap()
}

/// Validate one query written inline; the operation is the only one.
fn validate(query: &str, values: serde_json::Value) -> Vec<VariableProblem> {
    let defs = variable_definitions(query, None).expect("query parses");
    let values: BTreeMap<String, serde_json::Value> =
        serde_json::from_value(values).expect("values are object");
    validate_variables(&schema(), &defs, &values)
}

/// The paths of the reported problems, for compact assertions.
fn paths(problems: &[VariableProblem]) -> Vec<Vec<String>> {
    problems.iter().map(|p| p.path.clone()).collect()
}

#[test]
fn definitions_for_named_operation() {
    let defs = variable_definitions(
        "query A($a: Int) { a } query B($b: ID!, $c: [Role!]) { b }",
        Some("B"),
    )
    .unwrap();
    let names: Vec<_> = defs.iter().map(|d| d.name.as_str()).collect();
    assert_eq!(names, ["b", "c"]);
    assert!(!defs[0].has_default);
}

#[test]
fn definitions_for_the_only_operation_need_no_name() {
    let defs = variable_definitions("query ($a: Int = 3) { a }", None).unwrap();
    assert_eq!(defs.len(), 1);
    assert!(defs[0].has_default);
}

#[test]
fn multiple_operations_without_name_is_ambiguous() {
    let error = variable_definitions("query A { a } query B { b }", None).unwrap_err();
    assert_eq!(error, QueryError::Ambiguous);
}

#[test]
fn query_without_operations_is_no_operation() {
    let error = variable_definitions("fragment F on Query { a }", None).unwrap_err();
    assert_eq!(error, QueryError::NoOperation);
}

#[test]
fn parse_error_is_reported() {
    let error = variable_definitions("query (", None).unwrap_err();
    assert!(matches!(error, QueryError::Parse(_)), "got: {error:?}");
}

#[test]
fn unknown_variable_is_reported() {
    let problems = validate("query ($id: ID) { a }", json!({"id": "1", "extra": 2}));
    assert_eq!(paths(&problems), [vec!["extra".to_string()]]);
    assert_eq!(problems[0].variable.as_deref(), Some("extra"));
}

#[test]
fn missing_required_is_reported() {
    let problems = validate("query ($id: ID!) { a }", json!({}));
    assert_eq!(paths(&problems), [vec!["id".to_string()]]);
}

#[test]
fn null_for_non_null_is_reported() {
    let problems = validate("query ($id: ID!) { a }", json!({"id": null}));
    assert_eq!(paths(&problems), [vec!["id".to_string()]]);
}

#[test]
fn int_rejects_string_float_and_out_of_i32_range() {
    let query = "query ($n: Int) { a }";
    for bad in [
        json!({"n": "5"}),
        json!({"n": 5.5}),
        json!({"n": 3_000_000_000i64}),
    ] {
        let problems = validate(query, bad.clone());
        assert_eq!(problems.len(), 1, "`{bad}` must be rejected");
    }
    assert!(validate(query, json!({"n": 5})).is_empty());
    assert!(validate(query, json!({"n": -2})).is_empty());
}

#[test]
fn float_accepts_integer_and_float() {
    let query = "query ($f: Float) { a }";
    assert!(validate(query, json!({"f": 5})).is_empty());
    assert!(validate(query, json!({"f": 5.5})).is_empty());
    assert_eq!(validate(query, json!({"f": "5"})).len(), 1);
}

#[test]
fn boolean_rejects_string() {
    let query = "query ($b: Boolean) { a }";
    assert!(validate(query, json!({"b": true})).is_empty());
    assert_eq!(validate(query, json!({"b": "true"})).len(), 1);
}

#[test]
fn id_accepts_string_and_integer() {
    let query = "query ($id: ID) { a }";
    assert!(validate(query, json!({"id": "abc"})).is_empty());
    assert!(validate(query, json!({"id": 7})).is_empty());
    assert_eq!(validate(query, json!({"id": 1.5})).len(), 1);
}

#[test]
fn enum_rejects_unknown_value_and_hint_lists_values() {
    let query = "query ($role: Role) { a }";
    assert!(validate(query, json!({"role": "ADMIN"})).is_empty());

    let problems = validate(query, json!({"role": "GOD"}));
    assert_eq!(problems.len(), 1);
    let hint = problems[0].hint.as_deref().unwrap_or_default();
    assert!(
        hint.contains("ADMIN") && hint.contains("USER"),
        "got: {hint}"
    );
}

#[test]
fn input_object_rejects_unknown_field_with_path() {
    let problems = validate(
        "query ($filter: Filter) { a }",
        json!({"filter": {"tag": "x", "nope": 1}}),
    );
    assert_eq!(
        paths(&problems),
        [vec!["filter".to_string(), "nope".to_string()]]
    );
    assert_eq!(problems[0].variable.as_deref(), Some("filter"));
}

#[test]
fn input_object_reports_missing_required_field() {
    let problems = validate("query ($filter: Filter) { a }", json!({"filter": {}}));
    assert_eq!(
        paths(&problems),
        [vec!["filter".to_string(), "tag".to_string()]]
    );
}

#[test]
fn input_object_allows_missing_optional_or_defaulted_field() {
    let problems = validate(
        "query ($filter: Filter) { a }",
        json!({"filter": {"tag": "x"}}),
    );
    assert!(problems.is_empty(), "got: {problems:?}");
}

#[test]
fn nested_input_object_errors_carry_the_full_path() {
    let problems = validate(
        "query ($n: Nested) { a }",
        json!({"n": {"inner": {"tag": 5}}}),
    );
    assert_eq!(
        paths(&problems),
        [vec![
            "n".to_string(),
            "inner".to_string(),
            "tag".to_string()
        ]]
    );
}

#[test]
fn list_accepts_array_and_single_value() {
    let query = "query ($ids: [ID!]) { a }";
    assert!(validate(query, json!({"ids": ["a", "b"]})).is_empty());
    assert!(validate(query, json!({"ids": "a"})).is_empty());
    assert_eq!(validate(query, json!({"ids": [null]})).len(), 1);
    assert_eq!(validate(query, json!({"ids": [1, "a"]})).len(), 0);
}

#[test]
fn template_values_skip_type_checking_but_remain_present() {
    let query = "query ($n: Int!, $filter: Filter) { a }";
    let problems = validate(
        query,
        json!({"n": "{{var.n}}", "filter": {"tag": "{{var.tag}}", "limit": "{{var.limit}}"}}),
    );
    assert!(
        problems.is_empty(),
        "templates are skipped, got: {problems:?}"
    );
}

#[test]
fn custom_scalar_accepts_anything() {
    let problems = validate(
        "query ($d: DateTime, $bad: Nope) { a }",
        json!({"d": {"weird": [1, 2]}, "bad": 1}),
    );
    assert_eq!(paths(&problems), [vec!["bad".to_string()]]);
    assert!(
        problems[0].message.contains("unknown type"),
        "got: {:?}",
        problems[0]
    );
}

#[test]
fn problems_are_sorted_by_path() {
    let query = "query ($a: ID!, $b: ID!, $z: Int) { a }";
    let problems = validate(query, json!({"z": "no", "m": 1, "a": null, "b": null}));
    assert_eq!(
        paths(&problems),
        [
            vec!["a".to_string()],
            vec!["b".to_string()],
            vec!["m".to_string()],
            vec!["z".to_string()],
        ]
    );
}
