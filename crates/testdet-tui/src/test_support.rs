//! Fixtures for the crate's own unit tests.
//!
//! `App::new` needs a real `Config` and `Resolved`, and neither can be built
//! from a literal outside `testdet-core` (`Version`'s field and the last three
//! `Resolved` fields are private), so the fixtures are YAML files on disk.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// A fixture tree that removes itself when dropped.
pub(crate) struct Fixture {
    root: PathBuf,
}

impl Fixture {
    /// The fixture's root directory.
    pub(crate) fn root(&self) -> &Path {
        &self.root
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// Write a minimal one-environment, one-operation fixture and return it.
pub(crate) fn fixture_env(label: &str) -> Fixture {
    let root = fresh_root(label);
    write(
        &root,
        "testdet.yaml",
        "version: 1\n\
         name: demo\n\
         defaultEnvironment: local\n\
         collections: [products]\n\
         environments:\n\
         \x20 local:\n\
         \x20   baseUrl: http://localhost:8080\n",
    );
    write(
        &root,
        "products/list-products.yaml",
        "id: listProducts\n\
         description: List products\n\
         tags: [read]\n\
         request:\n\
         \x20 kind: http\n\
         \x20 method: GET\n\
         \x20 path: /products\n",
    );
    Fixture { root }
}

/// A GraphQL fixture with two presets, and a schema when `schema` is set.
///
/// The only declared variable is the `Filter` input object, so a preset that
/// sends a string where the schema wants `limit` is a type problem.
pub(crate) fn fixture_graphql(label: &str, schema: bool) -> Fixture {
    let root = fresh_root(label);
    let schema_line = if schema {
        "graphqlSchema: ./schema.graphql\n"
    } else {
        ""
    };
    write(
        &root,
        "testdet.yaml",
        &format!(
            "version: 1\n\
             name: demo\n\
             defaultEnvironment: local\n\
             collections: [products]\n\
             {schema_line}\
             environments:\n\
             \x20 local:\n\
             \x20   baseUrl: http://localhost:8080\n"
        ),
    );
    if schema {
        write(
            &root,
            "schema.graphql",
            "input Filter { tag: String! limit: Int }\n\
             enum Role { ADMIN USER }\n",
        );
    }
    write(
        &root,
        "products/list-products.yaml",
        "id: listProducts\n\
         description: List products\n\
         request:\n\
         \x20 kind: graphql\n\
         \x20 query: |\n\
         \x20   query ListProducts($filter: Filter) {\n\
         \x20     products(filter: $filter) { id }\n\
         \x20   }\n\
         \x20 variables:\n\
         \x20   filter:\n\
         \x20     tag: new\n\
         \x20 presets:\n\
         \x20   alice:\n\
         \x20     filter:\n\
         \x20       tag: alice\n\
         \x20   bob:\n\
         \x20     filter:\n\
         \x20       tag: bob\n\
         \x20       limit: 5\n",
    );
    Fixture { root }
}

/// The app over a fixture's config, resolved for its default environment.
pub(crate) fn app_for(fixture: &Fixture) -> crate::App {
    let options = testdet_core::config::LoadOptions {
        config: Some(fixture.root().join("testdet.yaml")),
        cwd: fixture.root().to_path_buf(),
        env: None,
    };
    let config = testdet_core::config::load_config(&options).expect("the fixture config loads");
    let resolved = testdet_core::config::resolve(&config, None, &[]).expect("the fixture resolves");
    crate::App::new(config, resolved)
}

fn fresh_root(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or_default();
    std::env::temp_dir().join(format!(
        "testdet-tui-{label}-{}-{nanos}",
        std::process::id()
    ))
}

fn write(root: &Path, relative: &str, content: &str) {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap_or_else(|error| {
            panic!("cannot create {}: {error}", parent.display());
        });
    }
    fs::write(&path, content)
        .unwrap_or_else(|error| panic!("cannot write {}: {error}", path.display()));
}
