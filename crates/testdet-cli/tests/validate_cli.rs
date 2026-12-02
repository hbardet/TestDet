//! Direct `validate::run` tests: rendered content and exit codes only.
//!
//! Stream separation (JSON on stdout, text on stderr) is asserted by spawning
//! the binary in `crates/testdet/tests/cli.rs`; these tests drive
//! `commands::validate::run` directly so they can pin exact output and codes
//! without depending on the process working directory.

use std::fs;
use std::path::{Path, PathBuf};

use testdet_cli::commands::validate::{self, ValidateArgs};
use testdet_cli::exit::Exit;
use testdet_cli::format::Format;

fn write(root: &Path, rel: &str, content: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn manifest() -> &'static str {
    "version: 1\nname: my-api\ncollections: [users]\n"
}

fn clean_operation() -> &'static str {
    "id: upload\nrequest:\n  kind: http\n  method: POST\n  path: /upload\n"
}

/// An operation whose `files.extra` entry is never referenced: Task 11 emits
/// `W_UNUSED_VAR` for it. (Task 13 adds the secret-specific warning case.)
fn warning_operation() -> &'static str {
    "id: upload\nrequest:\n  kind: http\n  method: POST\n  path: /upload\n  body:\n    kind: multipart\n    value:\n      doc: \"{{file.used}}\"\nfiles:\n  used:\n    path: ./doc.txt\n  extra:\n    path: ./extra.txt\n"
}

/// Three foreign request fields on `kind: http` → three `E_FOREIGN_FIELD`s.
fn invalid_operation() -> &'static str {
    "id: bad\nrequest:\n  kind: http\n  method: GET\n  path: /x\n  query: \"q\"\n  operationName: \"op\"\n  variables: {}\n"
}

/// Build the config tree and return the explicit `--config` path.
fn build_config(operation: &str, filename: &str) -> (tempfile::TempDir, PathBuf) {
    let root = tempfile::tempdir().unwrap();
    write(root.path(), "testdet/testdet.yaml", manifest());
    write(root.path(), &format!("testdet/users/{filename}"), operation);
    let config = root.path().join("testdet/testdet.yaml");
    (root, config)
}

fn validate(config: Option<PathBuf>, format: Format) -> (Exit, String) {
    validate::run(ValidateArgs {
        config,
        format,
        env: None,
    })
}

#[test]
fn clean_config_text_is_empty_and_exits_zero() {
    let (_root, config) = build_config(clean_operation(), "upload.yaml");
    let (exit, output) = validate(Some(config), Format::Text);
    assert_eq!(exit, Exit::Ok);
    assert_eq!(output, "", "a clean config renders nothing in text format");
}

#[test]
fn invalid_config_exits_one_and_lists_three_diagnostic_codes() {
    let (_root, config) = build_config(invalid_operation(), "bad.yaml");
    let (exit, output) = validate(Some(config), Format::Text);
    assert_eq!(exit, Exit::ConfigInvalid);
    // Exactly three E_FOREIGN_FIELD diagnostics; the text renderer repeats the
    // code once per diagnostic.
    assert_eq!(output.matches("E_FOREIGN_FIELD").count(), 3);
}

#[test]
fn json_clean_config_prints_empty_array() {
    let (_root, config) = build_config(clean_operation(), "upload.yaml");
    let (exit, output) = validate(Some(config), Format::Json);
    assert_eq!(exit, Exit::Ok);
    assert_eq!(output, "[]\n", "a clean config renders an empty JSON array");
}

#[test]
fn json_invalid_config_is_a_parseable_array_of_three() {
    let (_root, config) = build_config(invalid_operation(), "bad.yaml");
    let (exit, output) = validate(Some(config), Format::Json);
    assert_eq!(exit, Exit::ConfigInvalid);
    let parsed: Vec<serde_json::Value> = serde_json::from_str(&output).expect("valid JSON array");
    assert_eq!(parsed.len(), 3);
    for diagnostic in &parsed {
        assert_eq!(diagnostic["code"], "E_FOREIGN_FIELD");
    }
}

#[test]
fn warnings_alone_exit_zero() {
    let (_root, config) = build_config(warning_operation(), "upload.yaml");
    let (exit, output) = validate(Some(config), Format::Text);
    assert_eq!(exit, Exit::Ok, "warnings-only config must exit 0");
    assert!(output.contains("W_UNUSED_VAR"), "warning is rendered");
    assert!(!output.contains("error"), "no error text for a warning");
}

#[test]
fn unset_declared_secret_is_a_warning_that_exits_zero() {
    let root = tempfile::tempdir().unwrap();
    write(
        root.path(),
        "testdet/testdet.yaml",
        "version: 1\nname: my-api\ncollections: [ops]\ndefaultEnvironment: staging\nenvironments:\n  staging:\n    baseUrl: https://staging.example.com\n",
    );
    write(
        root.path(),
        "testdet/secrets/staging.yaml",
        "TESTDET_VALIDATE_UNSET:\n  description: declared but unset\n",
    );
    write(
        root.path(),
        "testdet/ops/login.yaml",
        "id: login\nrequest:\n  kind: http\n  method: GET\n  path: /login/{{env.TESTDET_VALIDATE_UNSET}}\n",
    );
    let config = root.path().join("testdet/testdet.yaml");

    let (exit, output) = validate(Some(config), Format::Text);
    assert_eq!(exit, Exit::Ok, "unset-secret warnings must exit 0");
    assert!(output.contains("W_UNSET_SECRET"), "warning is rendered");
    assert!(
        output.contains("TESTDET_VALIDATE_UNSET"),
        "the warning names the secret"
    );
}

#[test]
fn env_flag_selects_the_declaration_file() {
    let root = tempfile::tempdir().unwrap();
    write(
        root.path(),
        "testdet/testdet.yaml",
        "version: 1\nname: my-api\ncollections: [ops]\ndefaultEnvironment: staging\nenvironments:\n  staging:\n    baseUrl: https://staging.example.com\n  prod:\n    baseUrl: https://prod.example.com\n",
    );
    write(
        root.path(),
        "testdet/secrets/staging.yaml",
        "TOKEN:\n  description: staging token\n",
    );
    write(
        root.path(),
        "testdet/secrets/prod.yaml",
        "OTHER:\n  description: unrelated\n",
    );
    write(
        root.path(),
        "testdet/ops/login.yaml",
        "id: login\nrequest:\n  kind: http\n  method: GET\n  path: /login/{{env.TOKEN}}\n",
    );
    let config = root.path().join("testdet/testdet.yaml");

    // No --env: the default environment's (staging) declaration declares TOKEN.
    let (exit, output) = validate(Some(config.clone()), Format::Text);
    assert_eq!(exit, Exit::Ok, "staging declares TOKEN: {output}");

    // --env prod: prod's declaration omits TOKEN → E_UNKNOWN_ENV.
    let (exit, output) = validate::run(ValidateArgs {
        config: Some(config),
        format: Format::Text,
        env: Some("prod".to_string()),
    });
    assert_eq!(exit, Exit::ConfigInvalid);
    assert!(
        output.contains("E_UNKNOWN_ENV"),
        "prod does not declare TOKEN: {output}"
    );
}

#[test]
fn env_flag_checks_the_selected_environments_secret_source() {
    unsafe { std::env::remove_var("TESTDET_SELECTED_ENV_SECRET") };
    let root = tempfile::tempdir().unwrap();
    write(
        root.path(),
        "testdet/testdet.yaml",
        "version: 1
name: my-api
collections: [ops]
defaultEnvironment: staging
environments:
  staging:
    baseUrl: https://staging.example.com
    secrets:
      source: dotenv
      file: .env.staging
  prod:
    baseUrl: https://prod.example.com
    secrets:
      source: dotenv
      file: .env.prod
",
    );
    for env in ["staging", "prod"] {
        write(
            root.path(),
            &format!("testdet/secrets/{env}.yaml"),
            "TESTDET_SELECTED_ENV_SECRET:
  description: selected environment secret
",
        );
    }
    write(
        root.path(),
        "testdet/.env.staging",
        "TESTDET_SELECTED_ENV_SECRET=staging-value
",
    );
    write(root.path(), "testdet/.env.prod", "");
    write(
        root.path(),
        "testdet/ops/login.yaml",
        "id: login
request:
  kind: http
  method: GET
  path: /login/{{env.TESTDET_SELECTED_ENV_SECRET}}
",
    );
    let config = root.path().join("testdet/testdet.yaml");

    let (_, default_output) = validate(Some(config.clone()), Format::Text);
    assert!(
        !default_output.contains("W_UNSET_SECRET"),
        "{default_output}"
    );

    let (exit, output) = validate::run(ValidateArgs {
        config: Some(config),
        format: Format::Text,
        env: Some("prod".to_string()),
    });
    assert_eq!(exit, Exit::Ok);
    assert!(output.contains("W_UNSET_SECRET"), "{output}");
    assert!(output.contains("secrets/prod.yaml"), "{output}");
}

#[test]
fn ndjson_is_a_usage_error_for_validate() {
    let (_root, config) = build_config(clean_operation(), "upload.yaml");
    let (exit, output) = validate(Some(config), Format::Ndjson);
    assert_eq!(exit, Exit::Usage);
    assert!(output.contains("`--format ndjson` only applies to `run`"));
}

#[test]
fn snapshot_valid_config_warning_as_text() {
    let (root, config) = build_config(warning_operation(), "upload.yaml");
    let (exit, output) = validate(Some(config), Format::Text);
    assert_eq!(exit, Exit::Ok);
    let canonical_root = root.path().canonicalize().unwrap();
    let root_str = canonical_root.to_str().unwrap();
    insta::with_settings!({ filters => vec![(root_str, "<root>")] }, {
        insta::assert_snapshot!(output);
    });
}

#[test]
fn snapshot_invalid_config_three_diagnostics_as_text() {
    let (root, config) = build_config(invalid_operation(), "bad.yaml");
    let (exit, output) = validate(Some(config), Format::Text);
    assert_eq!(exit, Exit::ConfigInvalid);
    let canonical_root = root.path().canonicalize().unwrap();
    let root_str = canonical_root.to_str().unwrap();
    insta::with_settings!({ filters => vec![(root_str, "<root>")] }, {
        insta::assert_snapshot!(output);
    });
}

/// A manifest declaring `graphqlSchema`, the schema it points at, and one
/// GraphQL operation whose `bad` preset types `filter.limit` as a string.
fn build_graphql_config() -> (tempfile::TempDir, PathBuf) {
    let root = tempfile::tempdir().unwrap();
    write(
        root.path(),
        "testdet/testdet.yaml",
        "version: 1\nname: my-api\ncollections: [users]\ngraphqlSchema: ./schema.graphql\n",
    );
    write(
        root.path(),
        "testdet/schema.graphql",
        "input Filter { tag: String! limit: Int }\n",
    );
    write(
        root.path(),
        "testdet/users/user.yaml",
        "id: user\nrequest:\n  kind: graphql\n  query: |\n    query User($filter: Filter) {\n      user(filter: $filter) { id }\n    }\n  variables:\n    filter:\n      tag: \"new\"\n  presets:\n    bad:\n      filter:\n        tag: \"old\"\n        limit: \"5\"\n",
    );
    let config = root.path().join("testdet/testdet.yaml");
    (root, config)
}

#[test]
fn validate_reports_a_bad_preset() {
    let (_root, config) = build_graphql_config();
    let (exit, output) = validate(Some(config), Format::Text);
    assert_eq!(exit, Exit::ConfigInvalid);
    assert!(
        output.contains("E_GRAPHQL_VARIABLE_TYPE"),
        "a preset value of the wrong type is reported: {output}"
    );
    assert!(
        output.contains("request.presets.bad.filter.limit"),
        "the diagnostic points at the offending preset field: {output}"
    );
}
