//! Config discovery and collection scan.
//!
//! [`discover`] locates the manifest file (`testdet/testdet.yaml`), either by
//! walking up from the working directory or by honouring an explicit
//! `--config` path. [`load_config`] then loads the manifest, walks the
//! collections it names for operation files, and assembles the typed
//! [`Config`]. Every relative path in the config resolves against `root_dir` —
//! the directory containing the manifest — never the process working
//! directory.
//!
//! Discovery and the scan run in a single pass over the filesystem. Every
//! file found is parsed; a bad file contributes its diagnostics without
//! stopping the scan. Output diagnostics are sorted by `(file, line, column)`
//! so downstream renderers and snapshots are deterministic.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::config::Document;
use crate::config::crosscheck::crosscheck;
use crate::config::model::{Manifest, OneOrMany, SecretsDeclaration, User};
use crate::config::parse::{deserialize_validated, parse_manifest, parse_operation, parse_users};
use crate::config::schema;
use crate::config::validate::SchemaKind;
use crate::diagnostic::{Diagnostic, Diagnostics, Severity, codes};
use crate::graphql::GraphqlSchema;
use crate::operation::model::Operation;

/// How to locate the config: an explicit `--config` path, plus the working
/// directory used for upward discovery when `config` is `None`.
#[derive(Debug, Clone, Default)]
pub struct LoadOptions {
    pub config: Option<PathBuf>,
    pub cwd: PathBuf,
    /// The `--env` selection: picks `secrets/<env>.yaml`. `None` falls back
    /// to the manifest's `defaultEnvironment`, then the synthetic `local`.
    pub env: Option<String>,
}

/// The fully loaded config: manifest, the directory it lives in, and every
/// operation, user and secret declaration it names.
///
/// `root_dir` is the directory containing the manifest (for a standard layout
/// this is `…/testdet`). Every relative path in the config — collection
/// directories, `users.yaml`, `secrets/<env>.yaml` — resolves against it.
#[derive(Debug)]
pub struct Config {
    pub manifest: Manifest,
    pub root_dir: PathBuf,
    pub operations: BTreeMap<String, Operation>,
    pub users: BTreeMap<String, User>,
    /// The secrets declaration loaded from `secrets/<env>.yaml`; `None` when
    /// no declaration file exists for the resolved environment.
    pub secrets: Option<SecretsDeclaration>,
    /// The environment name the secrets declaration was resolved for (`--env`,
    /// then `defaultEnvironment`, then the synthetic `local`).
    pub secrets_env: String,
    /// `defaultLogin` from the users file; `None` when the file is absent.
    pub default_login: Option<String>,
    /// Operation id → the operation file that declared it. Cross-file
    /// validation (Task 11) uses this to attach each diagnostic to the
    /// operation file that owns the offending reference.
    pub operation_files: BTreeMap<String, PathBuf>,
    /// Operation file path → the parsed document, so cross-file diagnostics
    /// can attach exact spans without re-reading the file.
    pub documents: BTreeMap<PathBuf, Document>,
    /// The merged GraphQL schema from the manifest's `graphqlSchema` files;
    /// `None` when the manifest declares none or the files did not load.
    pub graphql_schema: Option<GraphqlSchema>,
}

/// Locate the manifest file, returning its path.
///
/// With no `config`, walk `cwd` and its parents to the filesystem root; the
/// first directory containing `testdet/testdet.yaml` wins. With `config`, a
/// directory resolves to `<dir>/testdet.yaml` then `<dir>/testdet/testdet.yaml`,
/// and a file is used as-is.
pub fn discover(opts: &LoadOptions) -> Result<PathBuf, Diagnostics> {
    match &opts.config {
        Some(path) => resolve_explicit(path),
        None => walk_up(&opts.cwd),
    }
}

/// Load the full config. On error the returned [`Diagnostics`] carries every
/// problem found (warnings included); on success the config is returned and
/// warnings are discarded (see [`load_diagnostics`] to collect them).
pub fn load_config(opts: &LoadOptions) -> Result<Config, Diagnostics> {
    let (config, mut diagnostics) = build(opts);
    if let Some(config) = &config {
        diagnostics.extend(crosscheck(config).iter().cloned());
    }
    sort(&mut diagnostics);
    if diagnostics.has_errors() {
        return Err(diagnostics);
    }
    // `build` returns `Some(config)` exactly when the manifest was found and
    // parsed, which is the only way to reach here with no errors.
    Ok(config.expect("no errors implies the manifest was found and parsed"))
}

/// Re-run discovery and the collection scan to collect every diagnostic —
/// warnings included — without requiring a clean config. This is the hook
/// Task 12 uses to recompute warnings for a config that loaded successfully.
pub fn load_diagnostics(opts: &LoadOptions) -> Diagnostics {
    let (config, mut diagnostics) = build(opts);
    if let Some(config) = &config {
        diagnostics.extend(crosscheck(config).iter().cloned());
    }
    sort(&mut diagnostics);
    diagnostics
}

/// Re-run discovery and the collection scan, returning the best-effort config
/// alongside every diagnostic (warnings included). Task 13's `validate` and
/// `env` commands use this so they can work over a config that also carries
/// crosscheck errors (e.g. an undeclared `{{env.X}}` reference).
pub fn load_with_diagnostics(opts: &LoadOptions) -> (Option<Config>, Diagnostics) {
    let (config, mut diagnostics) = build(opts);
    if let Some(config) = &config {
        diagnostics.extend(crosscheck(config).iter().cloned());
    }
    sort(&mut diagnostics);
    (config, diagnostics)
}

/// The single pass: discover, load the manifest, scan collections, load the
/// users file and the secrets declaration, accumulating every diagnostic.
/// Returns the best-effort config (built once the manifest parses) and the
/// sorted diagnostics.
fn build(opts: &LoadOptions) -> (Option<Config>, Diagnostics) {
    let mut diagnostics = Diagnostics::new();

    let manifest_path = match discover(opts) {
        Ok(path) => path,
        Err(err) => {
            diagnostics.extend(err.iter().cloned());
            sort(&mut diagnostics);
            return (None, diagnostics);
        }
    };

    let manifest_doc = match Document::load(&manifest_path) {
        Ok(doc) => doc,
        Err(err) => {
            diagnostics.extend(err.iter().cloned());
            sort(&mut diagnostics);
            return (None, diagnostics);
        }
    };

    let manifest = match parse_manifest(&manifest_doc) {
        Ok(manifest) => manifest,
        Err(err) => {
            diagnostics.extend(err.iter().cloned());
            sort(&mut diagnostics);
            return (None, diagnostics);
        }
    };

    let root_dir = manifest_dir(&manifest_path);

    let mut operations = BTreeMap::new();
    let mut operation_files = BTreeMap::new();
    let mut documents = BTreeMap::new();
    let mut sources = BTreeMap::new();
    let mut users = BTreeMap::new();
    let mut secrets = None;
    let mut default_login = None;

    // Collections: order preserved, duplicates allowed and harmless.
    for collection in &manifest.collections {
        let dir = root_dir.join(collection);
        let resolved = match std::fs::canonicalize(&dir) {
            Ok(resolved) if resolved.is_dir() => resolved,
            _ => {
                diagnostics.push(Diagnostic {
                    code: codes::E_UNKNOWN_FILE,
                    severity: Severity::Error,
                    file: None,
                    span: None,
                    path: None,
                    message: format!("collection directory does not exist: `{}`", dir.display()),
                    hint: None,
                });
                continue;
            }
        };
        scan_collection(
            &resolved,
            &root_dir,
            &mut operations,
            &mut operation_files,
            &mut documents,
            &mut sources,
            &mut diagnostics,
        );
    }

    // Users file (`<root_dir>/users.yaml`): optional; invalid → diagnostics.
    let users_path = root_dir.join("users.yaml");
    if users_path.is_file() {
        match Document::load(&users_path).and_then(|doc| parse_users(&doc)) {
            Ok(users_file) => {
                users = users_file.users;
                default_login = users_file.default_login;
            }
            Err(err) => diagnostics.extend(err.iter().cloned()),
        }
    }

    // Secrets declaration (`<root_dir>/secrets/<env>.yaml`): optional; invalid
    // → diagnostics. The environment is chosen by `--env`, then the manifest's
    // `defaultEnvironment`, then the synthetic `local`. A missing file leaves
    // the declaration `None` (no declaration file).
    let env = opts
        .env
        .clone()
        .or_else(|| manifest.default_environment.clone())
        .unwrap_or_else(|| "local".to_string());
    let secrets_path = root_dir.join("secrets").join(format!("{env}.yaml"));
    if secrets_path.is_file() {
        match Document::load(&secrets_path).and_then(|doc| {
            deserialize_validated::<SecretsDeclaration>(
                &doc,
                &schema::secrets(),
                SchemaKind::Secrets,
            )
        }) {
            Ok(declaration) => secrets = Some(declaration),
            Err(err) => diagnostics.extend(err.iter().cloned()),
        }
    }

    // GraphQL schema (`graphqlSchema`): optional; one file or a list, merged
    // into a single schema. A failure leaves the schema unset so the variable
    // checks are skipped instead of reporting every variable as unknown.
    let graphql_schema = load_graphql_schema(
        &manifest.graphql_schema,
        &root_dir,
        &manifest_path,
        &mut diagnostics,
    );

    sort(&mut diagnostics);

    let config = Config {
        manifest,
        root_dir,
        operations,
        users,
        secrets,
        secrets_env: env,
        default_login,
        operation_files,
        documents,
        graphql_schema,
    };
    (Some(config), diagnostics)
}

/// Load and merge the manifest's `graphqlSchema` files. Paths resolve
/// against `root_dir`; a single declared path is accepted as one-element
/// list by `OneOrMany`.
fn load_graphql_schema(
    declared: &OneOrMany<String>,
    root_dir: &Path,
    manifest_path: &Path,
    diagnostics: &mut Diagnostics,
) -> Option<GraphqlSchema> {
    if declared.is_empty() {
        return None;
    }
    let paths = declared
        .iter()
        .map(|path| root_dir.join(path))
        .collect::<Vec<_>>();
    match GraphqlSchema::load(&paths) {
        Ok(schema) => Some(schema),
        Err(err) => {
            diagnostics.push(Diagnostic {
                code: codes::E_GRAPHQL_SCHEMA,
                severity: Severity::Error,
                file: Some(manifest_path.to_path_buf()),
                span: None,
                path: Some("graphqlSchema".to_string()),
                message: format!("cannot load the GraphQL schema: {err}"),
                hint: Some("schema paths resolve against the config directory".to_string()),
            });
            None
        }
    }
}

/// Resolve an explicit `--config` path: a directory resolves to
/// `<dir>/testdet.yaml` then `<dir>/testdet/testdet.yaml`, and a file is used
/// as-is. A path that is neither an existing file nor a directory (or a
/// directory with no manifest) is one error naming the path.
fn resolve_explicit(path: &Path) -> Result<PathBuf, Diagnostics> {
    if path.is_dir() {
        let direct = path.join("testdet.yaml");
        if direct.is_file() {
            return Ok(direct);
        }
        let nested = path.join("testdet").join("testdet.yaml");
        if nested.is_file() {
            return Ok(nested);
        }
        return Err(Diagnostics::from(vec![Diagnostic {
            code: codes::E_UNKNOWN_FILE,
            severity: Severity::Error,
            file: None,
            span: None,
            path: None,
            message: format!(
                "no manifest found in config directory `{}`: expected `testdet.yaml` or `testdet/testdet.yaml`",
                path.display()
            ),
            hint: None,
        }]));
    }

    if path.is_file() {
        return Ok(path.to_path_buf());
    }

    Err(Diagnostics::from(vec![Diagnostic {
        code: codes::E_UNKNOWN_FILE,
        severity: Severity::Error,
        file: None,
        span: None,
        path: None,
        message: format!("config path does not exist: `{}`", path.display()),
        hint: None,
    }]))
}

/// Walk `cwd` and its parents to the filesystem root; the first directory
/// containing `testdet/testdet.yaml` wins. No match → one `E_UNKNOWN_FILE`.
fn walk_up(cwd: &Path) -> Result<PathBuf, Diagnostics> {
    let start = std::path::absolute(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    let mut dir = Some(start.clone());

    while let Some(current) = dir {
        let candidate = current.join("testdet").join("testdet.yaml");
        if candidate.is_file() {
            return Ok(candidate);
        }
        dir = current.parent().map(Path::to_path_buf);
    }

    Err(Diagnostics::from(vec![Diagnostic {
        code: codes::E_UNKNOWN_FILE,
        severity: Severity::Error,
        file: None,
        span: None,
        path: None,
        message: format!(
            "no manifest found: looked for `testdet/testdet.yaml` from `{}` up to the filesystem root",
            start.display()
        ),
        hint: Some("run `testdet init`-style layout: create testdet/testdet.yaml".to_string()),
    }]))
}

/// The directory containing the manifest, made absolute.
fn manifest_dir(manifest_path: &Path) -> PathBuf {
    let absolute =
        std::fs::canonicalize(manifest_path).unwrap_or_else(|_| manifest_path.to_path_buf());
    absolute
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Recursively scan one collection directory for operation files, in a
/// deterministic (sorted) order. A file that fails to parse contributes its
/// diagnostics but no operation; the scan never stops at the first failure.
fn scan_collection(
    dir: &Path,
    root_dir: &Path,
    operations: &mut BTreeMap<String, Operation>,
    operation_files: &mut BTreeMap<String, PathBuf>,
    documents: &mut BTreeMap<PathBuf, Document>,
    sources: &mut BTreeMap<String, PathBuf>,
    diagnostics: &mut Diagnostics,
) {
    let mut files = Vec::new();
    collect_yaml_files(dir, root_dir, &mut files, diagnostics);

    for file in files {
        let doc = match Document::load(&file) {
            Ok(doc) => doc,
            Err(err) => {
                diagnostics.extend(err.iter().cloned());
                continue;
            }
        };

        let operation = match parse_operation(&doc) {
            Ok(operation) => operation,
            Err(err) => {
                diagnostics.extend(err.iter().cloned());
                continue;
            }
        };

        if let Some(first) = sources.get(&operation.id) {
            diagnostics.push(Diagnostic {
                code: codes::E_DUPLICATE_ID,
                severity: Severity::Error,
                file: Some(file.clone()),
                span: doc.span_at("id"),
                path: Some("id".to_string()),
                message: format!(
                    "duplicate operation id `{}` defined in both `{}` and `{}`",
                    operation.id,
                    relative_to_root(first, root_dir),
                    relative_to_root(&file, root_dir),
                ),
                hint: None,
            });
            continue;
        }

        if let Some(stem) = file.file_stem().and_then(|s| s.to_str())
            && stem != operation.id
        {
            diagnostics.push(Diagnostic {
                code: codes::W_ID_FILENAME_MISMATCH,
                severity: Severity::Warning,
                file: Some(file.clone()),
                span: doc.span_at("id"),
                path: Some("id".to_string()),
                message: format!(
                    "operation id `{}` does not match the file name `{}`",
                    operation.id, stem
                ),
                hint: Some(format!(
                    "rename the file to `{}.yaml` or change the id to `{}`",
                    operation.id, stem
                )),
            });
        }

        documents.insert(file.clone(), doc);
        sources.insert(operation.id.clone(), file.clone());
        operations.insert(operation.id.clone(), operation.clone());
        operation_files.insert(operation.id, file);
    }
}

/// Recursively collect operation files (`*.yaml`/`*.yml`, case-sensitive,
/// skipping `users.yaml`) under `dir`, in deterministic sorted order.
///
/// A directory that cannot be read is an error, never a silent omission.
/// Symlinked files are followed, symlinked directories are not: the scan must
/// not loop or escape the collection.
fn collect_yaml_files(
    dir: &Path,
    root_dir: &Path,
    out: &mut Vec<PathBuf>,
    diagnostics: &mut Diagnostics,
) {
    let read_dir = match std::fs::read_dir(dir) {
        Ok(read_dir) => read_dir,
        Err(error) => {
            diagnostics.push(unreadable_directory(dir, root_dir, &error));
            return;
        }
    };

    let mut entries = Vec::new();
    for entry in read_dir {
        match entry {
            Ok(entry) => entries.push(entry),
            Err(error) => {
                diagnostics.push(unreadable_directory(dir, root_dir, &error));
            }
        }
    }
    entries.sort_by_key(|a| a.file_name());

    for entry in entries {
        let path = entry.path();
        match entry.file_type() {
            Ok(file_type) if file_type.is_dir() => {
                collect_yaml_files(&path, root_dir, out, diagnostics);
            }
            Ok(_) => {
                let is_file = std::fs::metadata(&path).is_ok_and(|meta| meta.is_file());
                if is_file && is_operation_file(&path) {
                    out.push(path);
                }
            }
            Err(error) => diagnostics.push(unreadable_directory(&path, root_dir, &error)),
        }
    }
}

/// The one diagnostic for a directory or entry the scan could not read.
fn unreadable_directory(path: &Path, root_dir: &Path, error: &std::io::Error) -> Diagnostic {
    Diagnostic {
        code: codes::E_UNKNOWN_FILE,
        severity: Severity::Error,
        file: None,
        span: None,
        path: None,
        message: format!(
            "could not read directory `{}`: {error}",
            relative_to_root(path, root_dir)
        ),
        hint: None,
    }
}

/// Whether `path` is an operation file: a `yaml`/`yml` file that is not the
/// users file.
fn is_operation_file(path: &Path) -> bool {
    if path.file_name().and_then(|name| name.to_str()) == Some("users.yaml") {
        return false;
    }
    matches!(
        path.extension().and_then(|ext| ext.to_str()),
        Some("yaml") | Some("yml")
    )
}

/// `path` expressed relative to `root_dir`, falling back to the full path.
fn relative_to_root(path: &Path, root_dir: &Path) -> String {
    path.strip_prefix(root_dir)
        .unwrap_or(path)
        .to_string_lossy()
        .into_owned()
}

/// Sort diagnostics by `(file, line, column)` with absent locations first.
fn sort(diagnostics: &mut Diagnostics) {
    let mut items: Vec<Diagnostic> = diagnostics.iter().cloned().collect();
    items.sort_by(|a, b| {
        a.file
            .cmp(&b.file)
            .then_with(|| {
                a.span
                    .map(|span| span.line)
                    .cmp(&b.span.map(|span| span.line))
            })
            .then_with(|| {
                a.span
                    .map(|span| span.column)
                    .cmp(&b.span.map(|span| span.column))
            })
    });
    *diagnostics = Diagnostics::from(items);
}
