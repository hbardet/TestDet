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

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Block, Clear, List, ListItem, ListState, Paragraph};
use testdet_core::graphql::{
    GraphqlSchema, QueryError, VariableDef, VariableProblem, validate_variables,
    variable_definitions,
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
    /// The block title for this source, before any edit.
    pub(crate) fn title(&self) -> String {
        match self {
            Self::Default => "Variables — default".to_string(),
            Self::Preset(name) => format!("Variables — preset: {name}"),
            Self::Empty => "Variables — empty".to_string(),
        }
    }

    /// The label the preset picker shows for this choice.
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
    pub(crate) schema_present: bool,
    /// The open preset picker, if any.
    pub(crate) picker: Option<PresetPicker>,
    /// Why the query's variable definitions could not be read, if they could not.
    ///
    /// Set means validation is skipped and running is blocked: without the
    /// definitions every row would look unknown.
    pub(crate) query_error: Option<String>,
    /// The query carries `{{...}}` templates, so it is not valid GraphQL until
    /// the engine resolves it at send time; the schema checks are skipped.
    pub(crate) templated: bool,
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
        // A templated query cannot be parsed here (see `templated`), and
        // treating it as a parse error would block a run that works.
        let templated = request.query.contains("{{");
        let (defined, query_error) = if templated {
            (Vec::new(), None)
        } else {
            match variable_definitions(&request.query, request.operation_name.as_deref()) {
                Ok(defined) => (defined, None),
                Err(error) => {
                    let reason = match error {
                        QueryError::Parse(_) => "the query does not parse",
                        QueryError::NoOperation => "the query declares no operation",
                        QueryError::Ambiguous => {
                            "the query declares several operations: set `operationName`"
                        }
                    };
                    (Vec::new(), Some(format!("`{operation}`: {reason}")))
                }
            }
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
            templated,
            scratch: false,
        }
    }

    /// The title the block draws: the source, or `scratch` once edited.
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
        // Without definitions every row would look unknown; the footer already
        // explains why the checks are skipped.
        if self.templated || self.query_error.is_some() {
            return;
        }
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
                // An empty buffer is what a censored value opens with: closing
                // the edit keeps the secret instead of clearing it.
                if buffer.is_empty() {
                    self.mode = EditorMode::Browse;
                    return Ok(());
                }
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

/// Draw the editor under the query, in `area`.
///
/// The block title names the set the rows came from, or `scratch` once they
/// were edited. Every value is scrubbed except the one being typed: the value
/// is about to be edited, so hiding it would make the editor unusable.
pub(crate) fn draw(app: &crate::App, frame: &mut Frame<'_>, area: Rect) {
    let Some(editor) = app.editor() else {
        return;
    };
    let mut lines: Vec<Line<'static>> = Vec::new();
    if editor.rows.is_empty() {
        lines.push(Line::from(Span::styled(
            "(no variables)",
            Style::default().fg(Color::DarkGray),
        )));
    }
    // Only the rows that fit: the cursor stays visible and the tail scrolls.
    let visible = usize::from(visible_rows(editor));
    let first = (editor.selected + 1).saturating_sub(visible);
    for index in first..(first + visible).min(editor.rows.len()) {
        lines.push(row_line(app, editor, index));
    }
    lines.push(Line::from(""));
    lines.extend(footer_lines(editor));
    let block = Block::bordered().title(editor.title());
    let paragraph = Paragraph::new(Text::from(lines)).block(block);
    frame.render_widget(paragraph, area);
}

/// How many terminal rows the editor asks for.
pub(crate) fn height(editor: &VariableEditor) -> u16 {
    let rows = u16::try_from(editor.rows.len().max(1)).unwrap_or(u16::MAX);
    // rows + footer + the blank line between them + two borders
    rows.saturating_add(footer_height(editor))
        .saturating_add(3)
        .clamp(4, 12)
}

/// How many lines the footer really draws: prompts, problems and the hints.
fn footer_height(editor: &VariableEditor) -> u16 {
    u16::try_from(footer_lines(editor).len()).unwrap_or(u16::MAX)
}

/// How many rows fit above the footer.
fn visible_rows(editor: &VariableEditor) -> u16 {
    height(editor)
        .saturating_sub(2)
        .saturating_sub(footer_height(editor).saturating_add(1))
}

/// One row: marker, name, and its value as compact JSON.
fn row_line(app: &crate::App, editor: &VariableEditor, index: usize) -> Line<'static> {
    let row = &editor.rows[index];
    let selected = index == editor.selected;
    // The one buffer being typed is shown raw; everything else is censored.
    let editing = selected && matches!(editor.mode, EditorMode::EditValue { .. });
    let value = if editing {
        match &editor.mode {
            EditorMode::EditValue { buffer } => format!("{buffer}_"),
            _ => String::new(),
        }
    } else {
        let json = testdet_core::serde_json::to_string(&row.value).unwrap_or_default();
        app.scrub(&json)
    };
    let problem = editor.problem_for(&row.name);
    let mut spans = vec![
        Span::styled(
            if selected { "▶ " } else { "  " }.to_string(),
            Style::default().fg(Color::Cyan),
        ),
        Span::raw(format!("{} = ", row.name)),
        Span::raw(value),
    ];
    if problem.is_some() {
        spans.push(Span::styled(
            " [!]",
            Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
        ));
    }
    let mut line = Line::from(spans);
    if problem.is_some() {
        line = line.style(Style::default().fg(Color::Red));
    } else if selected {
        line = line.style(Style::default().add_modifier(Modifier::BOLD));
    }
    line
}

/// The block's last lines: what is wrong, why types are unchecked, and the keys.
fn footer_lines(editor: &VariableEditor) -> Vec<Line<'static>> {
    let mut lines: Vec<Line<'static>> = Vec::new();
    if let EditorMode::AddName { buffer } = &editor.mode {
        lines.push(Line::from(format!("new variable name: {buffer}_")));
    }
    if let EditorMode::AddValue { name, buffer } = &editor.mode {
        lines.push(Line::from(format!("value for {name}: {buffer}_")));
    }
    if let Some(error) = &editor.query_error {
        lines.push(Line::from(Span::styled(
            error.clone(),
            Style::default().fg(Color::Red),
        )));
    }
    for problem in editor.problems.iter().take(2) {
        lines.push(Line::from(Span::styled(
            problem.message.clone(),
            Style::default().fg(Color::Red),
        )));
    }
    if editor.problems.len() > 2 {
        lines.push(Line::from(Span::styled(
            format!("(+{} more)", editor.problems.len() - 2),
            Style::default().fg(Color::Red),
        )));
    }
    if editor.templated {
        lines.push(Line::from(Span::styled(
            "templated query — variables unchecked",
            Style::default().fg(Color::DarkGray),
        )));
    }
    if editor.problems.is_empty() && !editor.schema_present && !editor.templated {
        lines.push(Line::from(Span::styled(
            "no schema configured — types unchecked",
            Style::default().fg(Color::DarkGray),
        )));
    }
    lines.push(Line::from(Span::styled(
        "Enter edit · a add · d delete · p presets · Ctrl-R run · Esc close",
        Style::default().fg(Color::DarkGray),
    )));
    lines
}

/// Draw the preset picker centred over `area`, like the user picker.
pub(crate) fn draw_picker(app: &crate::App, frame: &mut Frame<'_>, area: Rect) {
    let Some(picker) = app.editor().and_then(|editor| editor.picker.as_ref()) else {
        return;
    };
    let height = u16::try_from(picker.options.len())
        .unwrap_or(u16::MAX)
        .saturating_add(2);
    let width = 40.min(area.width);
    let popup = crate::picker::centered(area, width, height);
    frame.render_widget(Clear, popup);

    let current = app
        .editor()
        .map(|editor| editor.source.clone())
        .unwrap_or(PresetChoice::Default);
    let items: Vec<ListItem> = picker
        .options
        .iter()
        .map(|option| {
            let mut label = option.label();
            if *option == current {
                label.push_str(" (active)");
            }
            ListItem::new(Line::from(Span::raw(label)))
        })
        .collect();
    let mut state = ListState::default();
    state.select(Some(picker.cursor));
    let list = List::new(items)
        .block(
            Block::bordered()
                .title("presets · Enter choose · Esc cancel")
                .border_style(Style::default().fg(Color::Cyan)),
        )
        .highlight_style(
            Style::default()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        )
        .highlight_symbol("> ");
    frame.render_stateful_widget(list, popup, &mut state);
}
