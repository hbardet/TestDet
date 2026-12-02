//! Tests for loading and merging GraphQL SDL schema files.

use std::path::PathBuf;

use testdet_core::graphql::{GraphqlSchema, InputTypeDef, TypeRef};

/// The type of one field of `input Filter`, for compact assertions.
fn field(schema: &GraphqlSchema, input: &str, name: &str) -> (TypeRef, bool) {
    let def: &InputTypeDef = schema.input_type(input).expect("input type is known");
    let field = def
        .fields
        .iter()
        .find(|f| f.name == name)
        .unwrap_or_else(|| panic!("`{input}` has no field `{name}`"));
    (field.ty.clone(), field.has_default)
}

#[test]
fn parses_input_object_fields_types_and_defaults() {
    let schema = GraphqlSchema::from_sdl(
        r#"
        input Filter { tag: String! limit: Int = 10 nested: [[Role!]]! }
        enum Role { ADMIN USER }
        "#,
    )
    .unwrap();

    assert_eq!(
        field(&schema, "Filter", "tag"),
        (
            TypeRef::NonNull(Box::new(TypeRef::Named("String".into()))),
            false
        )
    );
    assert_eq!(
        field(&schema, "Filter", "limit"),
        (TypeRef::Named("Int".into()), true)
    );
    assert_eq!(
        field(&schema, "Filter", "nested"),
        (
            TypeRef::NonNull(Box::new(TypeRef::List(Box::new(TypeRef::List(Box::new(
                TypeRef::NonNull(Box::new(TypeRef::Named("Role".into())))
            )))))),
            false
        )
    );
}

#[test]
fn parses_enums_and_custom_scalars() {
    let schema = GraphqlSchema::from_sdl("enum Role { ADMIN USER } scalar DateTime").unwrap();
    assert_eq!(
        schema.enum_values("Role"),
        Some(["ADMIN".to_string(), "USER".to_string()].as_slice())
    );
    assert!(schema.is_scalar("DateTime"));
}

#[test]
fn merge_combines_inputs_enums_and_scalars_from_two_files() {
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("a.graphql");
    let b = dir.path().join("b.graphql");
    std::fs::write(&a, "input Filter { tag: String }").unwrap();
    std::fs::write(&b, "enum Role { ADMIN } scalar DateTime").unwrap();

    let schema = GraphqlSchema::load(&[a, b]).unwrap();
    assert!(schema.input_type("Filter").is_some());
    assert!(schema.enum_values("Role").is_some());
    assert!(schema.is_scalar("DateTime"));
}

#[test]
fn duplicate_type_across_files_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("a.graphql");
    let b = dir.path().join("b.graphql");
    std::fs::write(&a, "input Filter { tag: String }").unwrap();
    std::fs::write(&b, "input Filter { tag: Int }").unwrap();

    let error = GraphqlSchema::load(&[a.clone(), b.clone()]).unwrap_err();
    let message = error.to_string();
    assert!(message.contains("Filter"), "got: {message}");
    assert!(
        message.contains(&a.display().to_string()) && message.contains(&b.display().to_string()),
        "both files are named, got: {message}"
    );
}

#[test]
fn type_extension_is_rejected() {
    let error = GraphqlSchema::from_sdl("extend type Query { extra: Int }").unwrap_err();
    assert!(
        error.message.to_lowercase().contains("extension"),
        "got: {error}"
    );
}

#[test]
fn unreadable_file_reports_the_path() {
    let missing = PathBuf::from("/nonexistent/testdet-schema.graphql");
    let error = GraphqlSchema::load(std::slice::from_ref(&missing)).unwrap_err();
    assert_eq!(error.file, Some(missing.clone()));
    assert!(error.to_string().contains(&missing.display().to_string()));
}

#[test]
fn parse_error_reports_line_and_column() {
    let error = GraphqlSchema::from_sdl("input Filter {\n  tag: \n}").unwrap_err();
    assert!(
        error.message.contains("3:") || error.message.contains("line 3"),
        "the second line is named, got: {error}"
    );
}

#[test]
fn builtin_scalars_are_known() {
    let schema = GraphqlSchema::default();
    for name in ["Int", "Float", "String", "Boolean", "ID"] {
        assert!(schema.is_scalar(name), "`{name}` is a built-in scalar");
    }
    assert!(!schema.is_scalar("Missing"));
}

#[test]
fn empty_sdl_is_valid() {
    let schema = GraphqlSchema::from_sdl("").unwrap();
    assert!(schema.input_type("Anything").is_none());
}
