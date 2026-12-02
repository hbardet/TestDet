//! Integration tests for GraphQL schema wiring and variable crosscheck (§7.15).

use std::path::Path;

use tempfile::TempDir;

use testdet_core::config::discover::{Config, LoadOptions, load_with_diagnostics};
use testdet_core::diagnostic::{Diagnostic, Diagnostics, Severity, codes};

/// Write `content` at `dir/<relative>`, creating parent directories.
fn write(dir: &Path, relative: &str, content: &str) {
    let path = dir.join(relative);
    std::fs::create_dir_all(path.parent().expect("fixture path has a parent")).unwrap();
    std::fs::write(path, content).unwrap();
}

/// A `LoadOptions` rooted at `dir`, walking up from it with no `--config`.
fn from_cwd(dir: &Path) -> LoadOptions {
    LoadOptions {
        config: None,
        cwd: dir.to_path_buf(),
        env: None,
    }
}

fn manifest(extra: &str) -> String {
    format!("version: 1\nname: my-api\ncollections: [ops]\n{extra}")
}

const SCHEMA: &str =
    "input Filter {\n  tag: String!\n  limit: Int\n}\n\nenum Role {\n  ADMIN\n  USER\n}\n";

const QUERY: &str = "query User($id: ID!, $role: Role, $filter: Filter) { user(id: $id) { id } }";

/// A GraphQL operation with `query`, a `variables:` block and an optional
/// `presets:` block, both given as already-indented YAML.
fn operation(query: &str, variables: &str, presets: &str) -> String {
    let query = query
        .lines()
        .map(|line| format!("    {line}\n"))
        .collect::<String>();
    let mut out = format!("id: user\nrequest:\n  kind: graphql\n  query: |\n{query}");
    if !variables.is_empty() {
        out.push_str("  variables:\n");
        out.push_str(variables);
    }
    if !presets.is_empty() {
        out.push_str("  presets:\n");
        out.push_str(presets);
    }
    out
}

/// Load a config whose manifest declares `extra`, its schema at
/// `testdet/schema.graphql`, and the given operation file.
fn load(extra: &str, operation_yaml: &str) -> (TempDir, Option<Config>, Diagnostics) {
    let root = TempDir::new().unwrap();
    write(root.path(), "testdet/testdet.yaml", &manifest(extra));
    write(root.path(), "testdet/schema.graphql", SCHEMA);
    write(root.path(), "testdet/ops/user.yaml", operation_yaml);
    let (config, diagnostics) = load_with_diagnostics(&from_cwd(root.path()));
    (root, config, diagnostics)
}

/// Every diagnostic carrying `code`.
fn with_code<'a>(diagnostics: &'a Diagnostics, code: &str) -> Vec<&'a Diagnostic> {
    diagnostics.iter().filter(|d| d.code == code).collect()
}

fn code_list(diagnostics: &Diagnostics) -> Vec<&str> {
    diagnostics.iter().map(|d| d.code).collect()
}

const VALID_VARIABLES: &str = "    id: \"1\"\n    role: ADMIN\n    filter:\n      tag: new\n";
const VALID_PRESETS: &str = "    bob:\n      id: \"2\"\n      role: USER\n      filter:\n        tag: old\n        limit: 5\n";

#[test]
fn valid_presets_load_without_diagnostics() {
    let (_root, config, diagnostics) = load(
        "graphqlSchema: ./schema.graphql\n",
        &operation(QUERY, VALID_VARIABLES, VALID_PRESETS),
    );

    assert_eq!(code_list(&diagnostics), Vec::<&str>::new());
    let config = config.expect("the config loads");
    assert!(
        config.graphql_schema.is_some(),
        "the schema is merged onto the config"
    );
}

#[test]
fn unknown_variable_in_a_preset_is_reported() {
    let presets = "    bob:\n      id: \"2\"\n      extra: 1\n";
    let (_root, _config, diagnostics) = load(
        "graphqlSchema: ./schema.graphql\n",
        &operation(QUERY, VALID_VARIABLES, presets),
    );

    let hits = with_code(&diagnostics, codes::E_GRAPHQL_VARIABLE_UNKNOWN);
    assert_eq!(
        hits.len(),
        1,
        "one unknown variable, got {:?}",
        code_list(&diagnostics)
    );
    let diagnostic = hits[0];
    assert_eq!(diagnostic.severity, Severity::Error);
    assert_eq!(
        diagnostic.path.as_deref(),
        Some("request.presets.bob.extra")
    );
    assert!(
        diagnostic.span.is_some(),
        "the diagnostic points at the preset in the operation file"
    );
    assert!(
        diagnostic.message.contains("$extra"),
        "message names the variable, got: {:?}",
        diagnostic.message
    );
}

#[test]
fn missing_required_in_a_preset_is_reported() {
    let presets = "    bob:\n      id: \"2\"\n      filter:\n        limit: 5\n";
    let (_root, _config, diagnostics) = load(
        "graphqlSchema: ./schema.graphql\n",
        &operation(QUERY, VALID_VARIABLES, presets),
    );

    let hits = with_code(&diagnostics, codes::E_GRAPHQL_VARIABLE_MISSING);
    assert_eq!(
        hits.len(),
        1,
        "one missing field, got {:?}",
        code_list(&diagnostics)
    );
    assert_eq!(
        hits[0].path.as_deref(),
        Some("request.presets.bob.filter.tag")
    );
}

#[test]
fn wrong_type_in_default_variables_is_reported() {
    let variables = "    id: \"1\"\n    filter:\n      tag: new\n      limit: \"5\"\n";
    let (_root, _config, diagnostics) = load(
        "graphqlSchema: ./schema.graphql\n",
        &operation(QUERY, variables, ""),
    );

    let hits = with_code(&diagnostics, codes::E_GRAPHQL_VARIABLE_TYPE);
    assert_eq!(
        hits.len(),
        1,
        "one wrong type, got {:?}",
        code_list(&diagnostics)
    );
    assert_eq!(
        hits[0].path.as_deref(),
        Some("request.variables.filter.limit")
    );
    assert!(
        hits[0].message.contains("Int"),
        "message names the expected type, got: {:?}",
        hits[0].message
    );
}

#[test]
fn null_for_non_null_is_reported() {
    let variables = "    id: null\n";
    let (_root, _config, diagnostics) = load(
        "graphqlSchema: ./schema.graphql\n",
        &operation(QUERY, variables, ""),
    );

    let hits = with_code(&diagnostics, codes::E_GRAPHQL_VARIABLE_MISSING);
    assert_eq!(
        hits.len(),
        1,
        "one null for a non-null type, got {:?}",
        code_list(&diagnostics)
    );
    assert_eq!(hits[0].path.as_deref(), Some("request.variables.id"));
}

#[test]
fn template_value_is_skipped() {
    let extra = "graphqlSchema: ./schema.graphql\ndefaultEnvironment: dev\n";
    let root = TempDir::new().unwrap();
    write(root.path(), "testdet/testdet.yaml", &manifest(extra));
    write(root.path(), "testdet/schema.graphql", SCHEMA);
    write(
        root.path(),
        "testdet/secrets/dev.yaml",
        "API_TOKEN:\n  description: api token\n",
    );
    write(
        root.path(),
        "testdet/ops/user.yaml",
        &operation(QUERY, "    id: \"{{env.API_TOKEN}}\"\n", ""),
    );

    let (config, diagnostics) = load_with_diagnostics(&from_cwd(root.path()));

    assert_eq!(code_list(&diagnostics), Vec::<&str>::new());
    assert!(
        config.is_some(),
        "the config loads with a templated variable"
    );
}

#[test]
fn missing_schema_file_is_reported() {
    let (_root, config, diagnostics) = load(
        "graphqlSchema: ./nope.graphql\n",
        &operation(QUERY, VALID_VARIABLES, ""),
    );

    let hits = with_code(&diagnostics, codes::E_GRAPHQL_SCHEMA);
    assert_eq!(
        hits.len(),
        1,
        "one schema error, got {:?}",
        code_list(&diagnostics)
    );
    assert_eq!(hits[0].path.as_deref(), Some("graphqlSchema"));
    assert!(
        hits[0].hint.is_some(),
        "the hint explains where schema paths resolve"
    );
    assert!(
        config
            .expect("the rest of the config still loads")
            .graphql_schema
            .is_none(),
        "a failed schema leaves the checks off"
    );
}

#[test]
fn duplicate_type_across_schema_files_is_reported() {
    let root = TempDir::new().unwrap();
    write(
        root.path(),
        "testdet/testdet.yaml",
        &manifest("graphqlSchema: [a.graphql, b.graphql]\n"),
    );
    write(
        root.path(),
        "testdet/a.graphql",
        "input Filter {\n  tag: String\n}\n",
    );
    write(
        root.path(),
        "testdet/b.graphql",
        "input Filter {\n  tag: String\n}\n",
    );
    write(
        root.path(),
        "testdet/ops/user.yaml",
        &operation(QUERY, VALID_VARIABLES, ""),
    );

    let (_config, diagnostics) = load_with_diagnostics(&from_cwd(root.path()));

    let hits = with_code(&diagnostics, codes::E_GRAPHQL_SCHEMA);
    assert_eq!(
        hits.len(),
        1,
        "one duplicate, got {:?}",
        code_list(&diagnostics)
    );
    assert!(
        hits[0].message.contains("duplicate type"),
        "message names the duplicate, got: {:?}",
        hits[0].message
    );
}

#[test]
fn no_schema_configured_skips_variable_checks() {
    let presets = "    bob:\n      extra: 1\n";
    let (_root, config, diagnostics) = load("", &operation(QUERY, VALID_VARIABLES, presets));

    assert_eq!(code_list(&diagnostics), Vec::<&str>::new());
    assert!(
        config.expect("the config loads").graphql_schema.is_none(),
        "no graphqlSchema means no variable checks"
    );
}

#[test]
fn a_templated_query_is_not_parsed() {
    // The engine fills `{{...}}` in the query at send time, so a structural
    // template is not valid GraphQL here and must not be a config error.
    let (_root, config, diagnostics) = load(
        "graphqlSchema: ./schema.graphql\n",
        &operation(
            "query User($id: ID!) { user(id: {{var.user_id}}) { id } }",
            "    id: \"1\"\n",
            "",
        ),
    );

    assert!(config.is_some(), "{:?}", code_list(&diagnostics));
    assert_eq!(code_list(&diagnostics), Vec::<&str>::new());
}

#[test]
fn query_parse_error_is_reported() {
    let bad = "query User {\n";
    let (_root, _config, diagnostics) =
        load("graphqlSchema: ./schema.graphql\n", &operation(bad, "", ""));

    let hits = with_code(&diagnostics, codes::E_GRAPHQL_QUERY);
    assert_eq!(
        hits.len(),
        1,
        "one query error, got {:?}",
        code_list(&diagnostics)
    );
    assert_eq!(hits[0].path.as_deref(), Some("request.query"));
    assert!(hits[0].span.is_some(), "the query span is attached");
}

#[test]
fn multiple_operations_without_name_is_reported() {
    let query = "query A { __typename }\nquery B { __typename }";
    let (_root, _config, diagnostics) = load(
        "graphqlSchema: ./schema.graphql\n",
        &operation(query, "", ""),
    );

    let hits = with_code(&diagnostics, codes::E_MULTI_OPERATION);
    assert_eq!(
        hits.len(),
        1,
        "one ambiguous query, got {:?}",
        code_list(&diagnostics)
    );
    assert!(
        hits[0].message.contains("operationName"),
        "message names the missing field, got: {:?}",
        hits[0].message
    );
}

#[test]
fn empty_preset_name_is_reported() {
    let presets =
        "    \"\":\n      id: \"1\"\n      role: ADMIN\n      filter:\n        tag: new\n";
    let (_root, _config, diagnostics) = load(
        "graphqlSchema: ./schema.graphql\n",
        &operation(QUERY, VALID_PRESETS, presets),
    );

    let hits = with_code(&diagnostics, codes::E_GRAPHQL_PRESET);
    assert_eq!(
        hits.len(),
        1,
        "one empty preset name, got {:?}",
        code_list(&diagnostics)
    );
    assert_eq!(hits[0].path.as_deref(), Some("request.presets"));
}

/// A query that does not parse is a config error with or without a schema.
#[test]
fn query_parse_error_is_reported_without_a_schema() {
    let (_root, _config, diagnostics) = load(
        "",
        &operation(
            "query Broken($id: ID! { user(id: $id) { id } }",
            "    id: \"1\"\n",
            "",
        ),
    );

    let hits = with_code(&diagnostics, codes::E_GRAPHQL_QUERY);
    assert_eq!(hits.len(), 1, "got {:?}", code_list(&diagnostics));
    assert_eq!(hits[0].path.as_deref(), Some("request.query"));
}

#[test]
fn preset_with_unknown_env_reference_is_reported() {
    let extra = "graphqlSchema: ./schema.graphql\ndefaultEnvironment: dev\n";
    let root = TempDir::new().unwrap();
    write(root.path(), "testdet/testdet.yaml", &manifest(extra));
    write(root.path(), "testdet/schema.graphql", SCHEMA);
    write(
        root.path(),
        "testdet/secrets/dev.yaml",
        "API_TOKEN:\n  description: api token\n",
    );
    let presets = "    bob:\n      id: \"1\"\n      filter:\n        tag: \"{{env.NOPE}}\"\n";
    write(
        root.path(),
        "testdet/ops/user.yaml",
        &operation(QUERY, VALID_VARIABLES, presets),
    );

    let (_config, diagnostics) = load_with_diagnostics(&from_cwd(root.path()));

    let hits = with_code(&diagnostics, codes::E_UNKNOWN_ENV);
    assert_eq!(
        hits.len(),
        1,
        "one undeclared secret, got {:?}",
        code_list(&diagnostics)
    );
    assert_eq!(hits[0].path.as_deref(), Some("presets.bob.filter.tag"));
}
