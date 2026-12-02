//! State for the GraphQL variable editor the `v` key opens.
//!
//! The editor edits a *scratch* set: it starts as a copy of the operation's
//! default `variables` (or of a chosen preset), the rows are edited in memory,
//! and nothing here ever writes a file. `Ctrl-R` sends the scratch set as the
//! run's variables; `Enter` on the tree keeps sending the operation's own set,
//! so browsing the editor never changes what a normal run does.
//!
//! Validation lives in `testdet-core` and runs on every change when the
//! manifest declares a schema ([`GraphqlSchema`]); without one, only the
//! strict-JSON parse at commit time is checked.

use std::collections::BTreeMap;

use testdet_core::graphql::{
    GraphqlSchema, VariableDef, VariableProblem, validate_variables, variable_definitions,
};
use testdet_core::operation::model::GraphqlRequest;
use testdet_core::serde_json::Value;

/// Which variable set the rows came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PresetChoice {
    /// The operation's own `request.variables`.
    Default,
    /// A named entry of `request.presets`.
    Preset(String),
    /// Nothing at all: the run sends `{}`.
    Empty,
}

impl PresetChoice {
    // The renderer reads both, in the next commit of this branch.
    #[allow(dead_code)]
    /// The block title for this source, before any edit.
    pub(crate) fn title(&self) -> String {
        match self {
            Self::Default => "Variables — default".to_string(),
            Self::Preset(name) => format!("Variables — preset: {name}"),
            Self::Empty => "Variables — empty".to_string(),
        }
    }

    /// The label the preset picker shows for this choice.
    #[allow(dead_code)]
    pub(crate) fn label(&self) -> String {
        match self {
            Self::Default => "variables — default set".to_string(),
            Self::Preset(name) => format!("variables — preset: {name}"),
            Self::Empty => "(none) — empty set".to_string(),
        }
    }
}

/// One editable row: a variable and its JSON value.
#[derive(Debug, Clone)]
pub(crate) struct VariableRow {
    pub(crate) name: String,
    pub(crate) value: Value,
}

/// What the editor is doing with the keyboard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum EditorMode {
    /// Arrow keys move, `Enter` edits, the one-letter commands act.
    Browse,
    /// Editing the selected row's value as JSON text.
    EditValue { buffer: String },
    /// Typing the name of a new variable.
    AddName { buffer: String },
    /// Typing the value of the new variable `name`.
    AddValue { name: String, buffer: String },
}

/// The open editor: rows, cursor, mode, and the problems found so far.
#[derive(Debug, Clone)]
pub(crate) struct VariableEditor {
    /// The operation being edited.
    pub(crate) operation: String,
    /// Where the rows came from.
    pub(crate) source: PresetChoice,
    pub(crate) rows: Vec<VariableRow>,
    /// Index into [`VariableEditor::rows`].
    pub(crate) selected: usize,
    pub(crate) mode: EditorMode,
    /// Problems [`VariableEditor::revalidate`] found in the current rows.
    pub(crate) problems: Vec<VariableProblem>,
    /// The variables the query declares; empty when the query failed to parse.
    pub(crate) defined: Vec<VariableDef>,
    /// Whether the manifest declares a schema, so types are checked at all.
    #[allow(dead_code)]
    pub(crate) schema_present: bool,
    /// The open preset picker, if any.
    pub(crate) picker: Option<PresetPicker>,
    /// Why the query's variable definitions could not be read, if they could not.
    ///
    /// Set means validation is skipped and running is blocked: without the
    /// definitions every row would look unknown.
    pub(crate) query_error: Option<String>,
    /// Whether the rows were edited away from their source.
    pub(crate) scratch: bool,
}

/// The editor's preset picker: one row per selectable set.
#[derive(Debug, Clone)]
pub(crate) struct PresetPicker {
    pub(crate) options: Vec<PresetChoice>,
    pub(crate) cursor: usize,
}

impl VariableEditor {
    /// An editor over the operation's default `variables`.
    pub(crate) fn open(operation: &str, request: &GraphqlRequest, schema_present: bool) -> Self {
        let (defined, query_error) =
            match variable_definitions(&request.query, request.operation_name.as_deref()) {
                Ok(defined) => (defined, None),
                Err(_) => (
                    Vec::new(),
                    Some(format!(
                        "`{operation}`: cannot read the query's variables; fix the query first"
                    )),
                ),
            };
        Self {
            operation: operation.to_string(),
            source: PresetChoice::Default,
            rows: rows_of(&request.variables),
            selected: 0,
            mode: EditorMode::Browse,
            problems: Vec::new(),
            defined,
            schema_present,
            picker: None,
            query_error,
            scratch: false,
        }
    }

    /// The title the block draws: the source, or `scratch` once edited.
    #[allow(dead_code)]
    pub(crate) fn title(&self) -> String {
        if self.scratch {
            "Variables — scratch".to_string()
        } else {
            self.source.title()
        }
    }

    /// The set a run would send.
    pub(crate) fn scratch_variables(&self) -> BTreeMap<String, Value> {
        self.rows
            .iter()
            .map(|row| (row.name.clone(), row.value.clone()))
            .collect()
    }

    /// Replace the rows with `values`, as choosing a preset does.
    pub(crate) fn adopt(&mut self, values: &BTreeMap<String, Value>, source: PresetChoice) {
        self.rows = rows_of(values);
        self.source = source;
        self.scratch = false;
        self.selected = 0;
        self.mode = EditorMode::Browse;
        self.picker = None;
    }

    /// Re-run the schema checks over the current rows.
    pub(crate) fn revalidate(&mut self, schema: Option<&GraphqlSchema>) {
        self.problems.clear();
        if let Some(schema) = schema {
            self.problems = validate_variables(schema, &self.defined, &self.scratch_variables());
        }
    }

    /// Whether running is allowed: known definitions and no problems.
    pub(crate) fn can_run(&self) -> bool {
        self.problems.is_empty() && self.query_error.is_none()
    }

    /// Whether a text prompt (value or name) has the keyboard.
    pub(crate) fn is_typing(&self) -> bool {
        !matches!(self.mode, EditorMode::Browse)
    }

    /// The problem on the row named `name`, for the renderer to mark it.
    #[allow(dead_code)]
    pub(crate) fn problem_for(&self, name: &str) -> Option<&VariableProblem> {
        self.problems
            .iter()
            .find(|problem| problem.path.first().is_some_and(|first| first == name))
    }

    /// Append a character to the open text prompt.
    pub(crate) fn push(&mut self, character: char) {
        match &mut self.mode {
            EditorMode::EditValue { buffer } | EditorMode::AddName { buffer } => {
                buffer.push(character);
            }
            EditorMode::AddValue { buffer, .. } => buffer.push(character),
            EditorMode::Browse => {}
        }
    }

    /// Drop the last character of the open text prompt.
    pub(crate) fn pop(&mut self) {
        match &mut self.mode {
            EditorMode::EditValue { buffer } | EditorMode::AddName { buffer } => {
                buffer.pop();
            }
            EditorMode::AddValue { buffer, .. } => {
                buffer.pop();
            }
            EditorMode::Browse => {}
        }
    }

    /// Apply the open text prompt. An `Err` keeps the mode open.
    ///
    /// Committing a name moves on to its value, so the caller must check
    /// [`VariableEditor::is_typing`] to know whether anything is still pending.
    pub(crate) fn commit(&mut self) -> Result<(), String> {
        match self.mode.clone() {
            EditorMode::Browse => Ok(()),
            EditorMode::EditValue { buffer } => {
                let value = parse_value(&buffer)?;
                let index = self.selected;
                if let Some(row) = self.rows.get_mut(index) {
                    row.value = value;
                }
                self.mode = EditorMode::Browse;
                self.scratch = true;
                Ok(())
            }
            EditorMode::AddValue { name, buffer } => {
                let value = parse_value(&buffer)?;
                self.rows.push(VariableRow { name, value });
                self.selected = self.rows.len().saturating_sub(1);
                self.mode = EditorMode::Browse;
                self.scratch = true;
                Ok(())
            }
            EditorMode::AddName { buffer } => {
                let name = buffer.trim().to_string();
                if name.is_empty() {
                    return Err("a variable needs a name".to_string());
                }
                if self.rows.iter().any(|row| row.name == name) {
                    return Err(format!("`{name}` is already a variable"));
                }
                self.mode = EditorMode::AddValue {
                    name,
                    buffer: String::new(),
                };
                Ok(())
            }
        }
    }
    /// The value of the row under the cursor, as JSON text for an edit.
    pub(crate) fn selected_value_text(&self) -> Option<String> {
        let row = self.rows.get(self.selected)?;
        Some(testdet_core::serde_json::to_string(&row.value).unwrap_or_default())
    }
}

/// Parse a row's JSON text strictly: a bare word is not a string.
fn parse_value(text: &str) -> Result<Value, String> {
    testdet_core::serde_json::from_str(text)
        .map_err(|error| format!("not valid JSON: {error} — a string needs its quotes (\"text\")"))
}

/// Turn a variable set into rows, in name order (a `BTreeMap`'s own order).
pub(crate) fn rows_of(values: &BTreeMap<String, Value>) -> Vec<VariableRow> {
    values
        .iter()
        .map(|(name, value)| VariableRow {
            name: name.clone(),
            value: value.clone(),
        })
        .collect()
}
