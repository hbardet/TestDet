//! Tests for the config model types and their derived JSON Schemas.

use testdet_core::config::model::{HeaderMap, Manifest};
use testdet_core::config::schema;

#[test]
fn collections_is_required_and_graphql_path_defaults() {
    // A manifest omitting `collections` is invalid (`E_MISSING_FIELD`).
    let err = serde_json::from_str::<Manifest>(r#"{"version": 1}"#).unwrap_err();
    assert!(err.to_string().contains("collections"));

    // With `collections` present the manifest parses, and `graphqlPath`
    // defaults to `/graphql`.
    let manifest: Manifest =
        serde_json::from_str(r#"{"version": 1, "collections": ["operations"]}"#).unwrap();
    assert_eq!(manifest.collections, vec!["operations".to_string()]);
    assert_eq!(manifest.graphql_path, "/graphql");
}

#[test]
fn version_other_than_one_is_rejected() {
    let err = serde_json::from_str::<Manifest>(r#"{"version": 2, "collections": ["operations"]}"#)
        .unwrap_err();
    assert!(err.to_string().contains("version must be 1"));
}

#[test]
fn schema_forbids_unknown_fields_everywhere() {
    let s = serde_json::to_value(schema::manifest()).unwrap();
    assert_eq!(s["additionalProperties"], false);
    assert!(s["properties"]["version"].is_object());
    assert!(
        s["properties"]["environments"]["additionalProperties"].is_object()
            || s["properties"]["environments"]["additionalProperties"] == false
    );
}

#[test]
fn header_map_distinguishes_absent_from_unset() {
    // JSON is a YAML subset, so a serde_json round-trip exercises the same
    // `HeaderMap` deserialisation the YAML loader will drive.
    let headers: HeaderMap = serde_json::from_str(r#"{"A": "x", "B": null}"#).unwrap();

    // A string value is `Some`.
    assert_eq!(headers.0.get("A"), Some(&Some("x".to_string())));
    // An explicit null is `None` ("unset this header").
    assert_eq!(headers.0.get("B"), Some(&None));
    // A missing key is absent from the map entirely.
    assert!(!headers.0.contains_key("C"));
}

#[test]
fn manifest_reads_one_graphql_schema_path() {
    let m: Manifest = serde_json::from_str(
        r#"{"version":1,"collections":[],"graphqlSchema":"./schema.graphql"}"#,
    )
    .unwrap();
    assert_eq!(
        m.graphql_schema.iter().collect::<Vec<_>>(),
        vec![&"./schema.graphql".to_string()]
    );
}

#[test]
fn manifest_reads_a_list_of_graphql_schema_paths() {
    let m: Manifest = serde_json::from_str(
        r#"{"version":1,"collections":[],"graphqlSchema":["./a.graphql","./b.graphql"]}"#,
    )
    .unwrap();
    assert_eq!(
        m.graphql_schema.iter().collect::<Vec<_>>(),
        vec![&"./a.graphql".to_string(), &"./b.graphql".to_string()]
    );
}

#[test]
fn manifest_defaults_graphql_schema_to_empty() {
    let m: Manifest = serde_json::from_str(r#"{"version":1,"collections":[]}"#).unwrap();
    assert!(m.graphql_schema.is_empty());
}

#[test]
fn manifest_omits_empty_graphql_schema_when_serialized() {
    let m: Manifest = serde_json::from_str(r#"{"version":1,"collections":[]}"#).unwrap();
    let value = serde_json::to_value(&m).unwrap();
    assert!(value.get("graphqlSchema").is_none(), "got: {value}");
}

#[test]
fn graphql_request_parses_presets() {
    use testdet_core::operation::model::{GraphqlRequest, Request};

    let request: Request = serde_json::from_str(
        r#"{"kind":"graphql","query":"query { a }",
            "presets":{"alice":{"filter":{"tag":"new"},"id":"1"},
                       "bob":{"id":"2"}}}"#,
    )
    .unwrap();
    let Request::Graphql(GraphqlRequest { presets, .. }) = request else {
        panic!("expected a graphql request");
    };
    assert_eq!(
        presets.get("alice").unwrap().get("filter"),
        Some(&serde_json::json!({"tag": "new"}))
    );
    assert_eq!(presets.get("bob").unwrap().len(), 1);

    let without: Request =
        serde_json::from_str(r#"{"kind":"graphql","query":"query { a }"}"#).unwrap();
    let Request::Graphql(request) = without else {
        panic!("expected a graphql request");
    };
    assert!(request.presets.is_empty());
}

#[test]
fn http_request_rejects_presets() {
    let err = serde_json::from_str::<testdet_core::operation::model::Request>(
        r#"{"kind":"http","method":"GET","path":"/x","presets":{"a":{"id":"1"}}}"#,
    )
    .unwrap_err();
    assert!(err.to_string().contains("presets"), "got: {err}");
}

#[test]
fn graphql_request_omits_empty_presets_when_serialized() {
    use testdet_core::operation::model::Request;

    let request: Request =
        serde_json::from_str(r#"{"kind":"graphql","query":"query { a }"}"#).unwrap();
    let value = serde_json::to_value(&request).unwrap();
    assert!(value.get("presets").is_none(), "got: {value}");
}
