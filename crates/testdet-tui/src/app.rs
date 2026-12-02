//! Application state: the operation tree, the selection and the key actions.
//!
//! The `App` owns everything the drawn frame needs and nothing that talks to
//! the network: a key press returns an [`Action`] and the caller (the event
//! loop, or a test) decides what to do with it. Events produced by a run are
//! fed back in through [`App::apply_event`], which is the seam Task 21's
//! response viewer builds on.

use std::collections::BTreeMap;
use std::sync::Arc;

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout};
use testdet_core::Event;
use testdet_core::config::{Config, Resolved};
use testdet_core::operation::model::{Operation, Request};
use testdet_core::outcome::Outcome;
use testdet_core::redact::Redactor;
use testdet_core::serde_json::Value;

use crate::body_view::BodyView;
use crate::keys;
use crate::picker::{self, Picker};
use crate::request_pane;
use crate::response_pane::{self, Tab};
use crate::tree;
use crate::var_store::VarStore;
use crate::variables::{EditorMode, PresetChoice, PresetPicker, VariableEditor};

/// What a key press asks the frontend to do.
///
/// `handle_key` applies the state change it can apply on its own (selection,
/// filter text, user and environment cursor) and returns the action the
/// caller may forward to a [`Driver`](crate::Driver).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Nothing to do.
    None,
    /// Run the named operation.
    Run(String),
    /// Run the named operation with this variable set instead of its own.
    RunWithVariables(String, BTreeMap<String, Value>),
    /// Leave the UI.
    Quit,
    /// Cancel the in-flight run.
    Cancel,
    /// Switch to the named user; an empty name means anonymous.
    SwitchUser(String),
    /// Switch to the named environment.
    SwitchEnv(String),
    /// Store a selected response node as a variable (Task 21 owns the source).
    StoreVar,
    /// The filter query changed (live filtering happens on each keystroke).
    Filter(String),
}

/// One directory of operations in the tree.
#[derive(Debug)]
pub(crate) struct Group {
    /// The operation file's parent directory, relative to the config root.
    pub(crate) name: String,
    /// Operation ids in this group, sorted by id.
    pub(crate) operations: Vec<String>,
}

/// The TUI's whole state.
pub struct App {
    pub(crate) config: Config,
    pub(crate) resolved: Resolved,
    pub(crate) groups: Vec<Group>,
    /// The operations that survive the current filter, in display order.
    pub(crate) visible: Vec<String>,
    /// Index into [`App::visible`].
    pub(crate) selected: usize,
    pub(crate) filter: String,
    pub(crate) filtering: bool,
    pub(crate) user: Option<String>,
    pub(crate) env: String,
    /// The operation currently in flight, once one was started.
    pub(crate) running: Option<String>,
    /// Every event received so far, for Task 21's response viewer.
    /// The last status line, shown in the banner.
    pub(crate) status: Option<String>,
    /// The last finished outcome, redacted, as the response pane renders it.
    pub(crate) outcome: Option<Outcome>,
    /// That outcome's body, already turned into display lines.
    pub(crate) body: Option<BodyView>,
    /// Which response tab is showing.
    pub(crate) tab: Tab,
    /// Variables the user stored with `s`; in memory, this session only.
    pub(crate) vars: VarStore,
    /// The redactor every rendered header, cookie and body passes through.
    pub(crate) redactor: Arc<Redactor>,
    /// The user picker, while `u` has it open.
    pub(crate) picker: Option<Picker>,
    /// The GraphQL variable editor, while `v` has it open.
    pub(crate) editor: Option<VariableEditor>,
}

impl App {
    /// Build the app from a loaded config and its resolved environment.
    #[must_use]
    pub fn new(config: Config, resolved: Resolved) -> Self {
        let groups = group_operations(&config);
        let visible = groups
            .iter()
            .flat_map(|group| group.operations.iter().cloned())
            .collect();
        let env = resolved.env_name.clone();
        Self {
            config,
            resolved,
            groups,
            visible,
            selected: 0,
            filter: String::new(),
            filtering: false,
            user: None,
            env,
            running: None,
            status: None,
            outcome: None,
            body: None,
            tab: Tab::Body,
            vars: VarStore::new(),
            redactor: Arc::new(Redactor::new()),
            picker: None,
            editor: None,
        }
    }

    /// Select the user to start as. `None` is anonymous.
    ///
    /// `App::new` is pinned to `(config, resolved)`, which cannot carry the
    /// `--user` argument, so the CLI applies it through this builder.
    #[must_use]
    pub fn with_user(mut self, user: Option<String>) -> Self {
        self.user = user;
        self
    }

    /// Share the caller's redactor instead of an empty one.
    ///
    /// The TUI itself never builds a redactor (that would read secrets), so the
    /// host — which already has one for the runs it dispatches — passes it in.
    #[must_use]
    pub fn with_redactor(mut self, redactor: Arc<Redactor>) -> Self {
        self.redactor = redactor;
        self
    }

    /// Interpret one key press.
    pub fn handle_key(&mut self, key: crossterm::event::KeyEvent) -> Action {
        keys::handle_key(self, key)
    }

    /// Render the frame: tree on the left, request and response on the right.
    pub fn draw(&self, frame: &mut Frame<'_>) {
        let [left, right] =
            Layout::horizontal([Constraint::Length(32), Constraint::Min(0)]).areas(frame.area());
        tree::draw(self, frame, left);

        let [request, response] =
            Layout::vertical([Constraint::Percentage(60), Constraint::Percentage(40)]).areas(right);
        if let Some(editor) = self.editor() {
            // The editor takes the bottom of the request pane; the query keeps
            // the rest, so it stays readable while variables are edited.
            let [query, variables_area] = Layout::vertical([
                Constraint::Min(3),
                Constraint::Length(crate::variables::height(editor)),
            ])
            .areas(request);
            request_pane::draw(self, frame, query);
            crate::variables::draw(self, frame, variables_area);
        } else {
            request_pane::draw(self, frame, request);
        }
        response_pane::draw(self, frame, response);
        picker::draw(self, frame, frame.area());
        crate::variables::draw_picker(self, frame, frame.area());
    }

    /// Feed one engine event into the app.
    ///
    /// The event drives the in-flight flag, the response pane and the banner;
    /// nothing keeps a history of it (§7.16).
    pub fn apply_event(&mut self, event: Event) {
        match &event {
            Event::Started { operation, .. } => {
                self.running = Some(operation.clone());
                self.status = Some(format!("running {operation}"));
            }
            Event::Sent { bytes } => self.status = Some(format!("sent {bytes} bytes")),
            Event::Received {
                status, elapsed, ..
            } => {
                self.status = Some(format!("{status} in {} ms", elapsed.as_millis()));
            }
            Event::Failed { diagnostic } => {
                self.running = None;
                self.status = Some(diagnostic.message.clone());
            }
            Event::Finished { outcome } => {
                self.running = None;
                self.status = Some(format!("{}: HTTP {}", outcome.operation, outcome.status));
                let mut body = body_of(outcome);
                body.set_filter(Some(&self.filter));
                self.body = Some(body);
                self.outcome = Some(outcome.clone());
                self.tab = Tab::Body;
            }
        }
    }

    /// Apply the config the host re-resolved for the new environment (C2).
    ///
    /// The response pane is cleared: an outcome, its cookies and its
    /// variables all belong to the environment they came from, so showing them
    /// under the new banner would be a lie — and sending a token from one
    /// environment to another is a credential leak (§7.10).
    pub fn apply_resolved(&mut self, resolved: Resolved) {
        self.env = resolved.env_name.clone();
        self.resolved = resolved;
        self.outcome = None;
        self.body = None;
        self.vars = VarStore::new();
        self.status = Some(format!("environment: {}", self.env));
    }

    /// Put a host message (e.g. a failed environment switch) in the banner.
    pub fn report(&mut self, message: impl Into<String>) {
        self.status = Some(message.into());
    }

    /// The operation id the cursor is on.
    #[must_use]
    pub fn selected_operation(&self) -> Option<&str> {
        self.visible.get(self.selected).map(String::as_str)
    }

    /// The user operations run as; `None` is anonymous.
    #[must_use]
    pub fn user(&self) -> Option<&str> {
        self.user.as_deref()
    }

    /// Whether a run is in flight (so `Esc` means cancel).
    #[must_use]
    pub fn is_running(&self) -> bool {
        self.running.is_some()
    }

    /// The current filter query.
    #[must_use]
    pub fn filter(&self) -> &str {
        &self.filter
    }

    /// Whether the filter prompt has the keyboard.
    #[must_use]
    pub fn filtering(&self) -> bool {
        self.filtering
    }

    /// The environment the config was resolved for.
    #[must_use]
    pub fn environment(&self) -> &str {
        &self.env
    }

    /// The last status line, if any event or key produced one.
    #[must_use]
    pub fn status(&self) -> Option<&str> {
        self.status.as_deref()
    }

    /// The last finished outcome, if any.
    #[must_use]
    pub fn outcome(&self) -> Option<&Outcome> {
        self.outcome.as_ref()
    }

    /// The last finished body, already prepared for display.
    #[must_use]
    pub fn body(&self) -> Option<&BodyView> {
        self.body.as_ref()
    }

    /// The operation a run is waiting on, once one was started.
    #[must_use]
    pub fn running_operation(&self) -> Option<&str> {
        self.running.as_deref()
    }

    /// Variables stored with `s` in this session.
    #[must_use]
    pub fn vars(&self) -> &VarStore {
        &self.vars
    }

    /// Store one variable, as `s` does for a whole response (§7.16).
    ///
    /// What `s` does for a whole response, for one value.
    ///
    /// The key handler stores every field of the last response; this is the
    /// single-value form. It exists so a host — or a test driving the real
    /// driver — can put a value in the session store before any response has
    /// arrived. The value stays in memory: nothing here is persisted.
    pub fn store_var(&mut self, name: &str, value: Value, source: impl Into<String>) {
        self.vars.store(name, value, source.into());
    }

    /// The variable map a run of `operation` would use: the resolved stack
    /// (operation → env → user → `--var`) with the stored values layered on
    /// top, so a stored value always wins (§7.19).
    #[must_use]
    pub fn vars_for(&self, operation: &str) -> BTreeMap<String, Value> {
        let mut vars = self
            .config
            .operations
            .get(operation)
            .map_or_else(BTreeMap::new, |operation| {
                self.resolved.vars_for(operation, self.user.as_deref())
            });
        vars.extend(self.vars.as_overrides());
        vars
    }

    /// Open the variable editor for the selection (`v`).
    ///
    /// Only GraphQL requests have variables, and only when no run is in
    /// flight: the scratch set belongs to the run it would start.
    pub(crate) fn open_variable_editor(&mut self) {
        if self.running.is_some() {
            self.status = Some("cannot edit variables while a run is in flight".to_string());
            return;
        }
        let Some(id) = self.selected_operation().map(str::to_string) else {
            return;
        };
        let Some(operation) = self.config.operations.get(&id) else {
            return;
        };
        let Request::Graphql(request) = &operation.request else {
            self.status = Some(format!(
                "`{id}` is an HTTP request: there are no GraphQL variables to edit"
            ));
            return;
        };
        let schema_present = self.config.graphql_schema.is_some();
        let mut editor = VariableEditor::open(&id, request, schema_present);
        editor.revalidate(self.config.graphql_schema.as_ref());
        self.status = editor.query_error.clone();
        self.editor = Some(editor);
    }

    /// Whether the variable editor has the keyboard.
    pub(crate) fn editing_variables(&self) -> bool {
        self.editor.is_some()
    }

    /// The open variable editor, if `v` opened one.
    pub(crate) fn editor(&self) -> Option<&VariableEditor> {
        self.editor.as_ref()
    }

    /// Replace the rows with a preset's complete set, or with the default one.
    ///
    /// A set is always adopted whole: presets never merge with `variables`.
    pub(crate) fn choose_preset(&mut self, choice: PresetChoice) {
        let Some(editor) = self.editor.as_mut() else {
            return;
        };
        let Some(operation) = self.config.operations.get(&editor.operation) else {
            return;
        };
        let Request::Graphql(request) = &operation.request else {
            return;
        };
        let values = match &choice {
            PresetChoice::Default => request.variables.clone(),
            PresetChoice::Preset(name) => request.presets.get(name).cloned().unwrap_or_default(),
            PresetChoice::Empty => BTreeMap::new(),
        };
        editor.adopt(&values, choice);
        editor.revalidate(self.config.graphql_schema.as_ref());
    }

    /// Open the preset picker with the cursor on the current source.
    pub(crate) fn open_preset_picker(&mut self) {
        let Some(editor) = self.editor.as_mut() else {
            return;
        };
        let Some(operation) = self.config.operations.get(&editor.operation) else {
            return;
        };
        let Request::Graphql(request) = &operation.request else {
            return;
        };
        let mut options = vec![PresetChoice::Default];
        options.extend(request.presets.keys().cloned().map(PresetChoice::Preset));
        options.push(PresetChoice::Empty);
        let source = editor.source.clone();
        let cursor = options
            .iter()
            .position(|option| *option == source)
            .unwrap_or(0);
        editor.picker = Some(PresetPicker { options, cursor });
    }

    /// Move the preset picker's cursor down one row.
    pub(crate) fn preset_picker_next(&mut self) {
        if let Some(picker) = self
            .editor
            .as_mut()
            .and_then(|editor| editor.picker.as_mut())
            && picker.cursor + 1 < picker.options.len()
        {
            picker.cursor += 1;
        }
    }

    /// Move the preset picker's cursor up one row.
    pub(crate) fn preset_picker_previous(&mut self) {
        if let Some(picker) = self
            .editor
            .as_mut()
            .and_then(|editor| editor.picker.as_mut())
        {
            picker.cursor = picker.cursor.saturating_sub(1);
        }
    }

    /// Adopt the preset under the picker's cursor and close it.
    pub(crate) fn preset_picker_confirm(&mut self) {
        let choice = self
            .editor
            .as_ref()
            .and_then(|editor| editor.picker.as_ref())
            .and_then(|picker| picker.options.get(picker.cursor).cloned());
        if let Some(choice) = choice {
            self.choose_preset(choice);
        }
    }

    /// Close the preset picker, keeping the current set.
    pub(crate) fn preset_picker_cancel(&mut self) {
        if let Some(editor) = self.editor.as_mut() {
            editor.picker = None;
        }
    }

    /// Move the row cursor by `delta`, clamped to the rows.
    pub(crate) fn move_row(&mut self, delta: isize) {
        let Some(editor) = self.editor.as_mut() else {
            return;
        };
        let last = editor.rows.len().saturating_sub(1);
        if editor.rows.is_empty() {
            return;
        }
        let moved = editor.selected as isize + delta;
        editor.selected = moved.clamp(0, last as isize) as usize;
    }

    /// Open the selected row's value for editing, as JSON text.
    pub(crate) fn start_edit_value(&mut self) {
        let Some(buffer) = self
            .editor
            .as_ref()
            .and_then(|editor| editor.selected_value_text())
        else {
            self.status = Some("nothing to edit: press `a` to add a variable".to_string());
            return;
        };
        // A censored value must not become readable by pressing Enter: open an
        // empty buffer instead, and a commit of it keeps the value unchanged.
        let buffer = if self.scrub(&buffer) == buffer {
            buffer
        } else {
            String::new()
        };
        if let Some(editor) = self.editor.as_mut() {
            editor.mode = EditorMode::EditValue { buffer };
        }
    }

    /// Type one character into the open prompt.
    pub(crate) fn push_editor_char(&mut self, character: char) {
        if let Some(editor) = self.editor.as_mut() {
            editor.push(character);
        }
    }

    /// Drop one character from the open prompt.
    pub(crate) fn pop_editor_char(&mut self) {
        if let Some(editor) = self.editor.as_mut() {
            editor.pop();
        }
    }

    /// Abandon the open prompt, keeping the rows as they were.
    pub(crate) fn cancel_editor_mode(&mut self) {
        if let Some(editor) = self.editor.as_mut() {
            editor.mode = EditorMode::Browse;
        }
    }

    /// Commit the open prompt; `true` when nothing is left to type.
    ///
    /// JSON is parsed strictly: a bare `abc` is not the string `"abc"`, and
    /// a rejected buffer keeps its prompt open so nothing is silently lost.
    pub(crate) fn commit_buffer(&mut self) -> bool {
        let Some(editor) = self.editor.as_mut() else {
            return true;
        };
        match editor.commit() {
            Ok(()) => {
                editor.revalidate(self.config.graphql_schema.as_ref());
                !editor.is_typing()
            }
            Err(message) => {
                self.status = Some(message);
                false
            }
        }
    }

    /// Start typing a new variable's name.
    pub(crate) fn start_add(&mut self) {
        if let Some(editor) = self.editor.as_mut() {
            editor.mode = EditorMode::AddName {
                buffer: String::new(),
            };
        }
    }

    /// Delete the selected row. The set is scratch, so nothing confirms it.
    pub(crate) fn start_delete(&mut self) {
        let Some(editor) = self.editor.as_mut() else {
            return;
        };
        if editor.rows.is_empty() {
            return;
        }
        let index = editor.selected;
        editor.rows.remove(index);
        editor.selected = index.min(editor.rows.len().saturating_sub(1));
        editor.scratch = true;
        editor.revalidate(self.config.graphql_schema.as_ref());
    }

    /// Close the editor and discard the scratch set.
    pub(crate) fn close_editor(&mut self) {
        self.editor = None;
    }

    /// `Ctrl-R`: run the selection with the scratch set.
    ///
    /// A set with problems, or a value still being typed, never runs: the
    /// schema said it would fail, so the request is not sent.
    pub(crate) fn run_scratch(&mut self) -> Action {
        let Some(editor) = self.editor.as_ref() else {
            return Action::None;
        };
        if self.running.is_some() {
            return Action::None;
        }
        // A buffer that would not commit already reported why it was rejected.
        if editor.is_typing() {
            return Action::None;
        }
        if !editor.can_run() {
            self.status = Some("fix variables before running".to_string());
            return Action::None;
        }
        let operation = editor.operation.clone();
        let variables = editor.scratch_variables();
        self.running = Some(operation.clone());
        Action::RunWithVariables(operation, variables)
    }

    pub(crate) fn config(&self) -> &Config {
        &self.config
    }

    pub(crate) fn tab(&self) -> Tab {
        self.tab
    }

    /// Scrub one rendered value. Used for every header and cookie value the
    /// pane prints: the engine already redacted the outcome, and redacting
    /// again is idempotent, so a value can never slip through raw.
    pub(crate) fn scrub(&self, value: &str) -> String {
        self.redactor.scrub(value)
    }

    /// Flip the body between expanded and collapsed.
    pub(crate) fn toggle_collapse(&mut self) {
        if let Some(body) = &mut self.body {
            body.toggle_collapsed();
        }
    }

    /// Show the next response tab.
    pub(crate) fn next_tab(&mut self) {
        self.tab = self.tab.next();
    }

    /// Show the previous response tab.
    pub(crate) fn previous_tab(&mut self) {
        self.tab = self.tab.previous();
    }

    /// Store the last response's fields as variables (`s`).
    ///
    /// A GraphQL `data` object is unwrapped first — `{"data":{"token":"…"}}`
    /// stores `token`, not `data`. Anything that is not a JSON object is stored
    /// whole under `response`.
    ///
    /// A value that came out censored is not stored: `s` used to keep
    /// `<NAME>-CENSORED` and send that literal on the next run (§7.12).
    pub(crate) fn store_selection(&mut self) {
        let Some(outcome) = &self.outcome else {
            self.status = Some("nothing to store: no response yet".to_string());
            return;
        };
        let Some(body) = &outcome.body else {
            self.status = Some("nothing to store: the body was not retained".to_string());
            return;
        };
        let Ok(value) = testdet_core::serde_json::from_slice::<Value>(body) else {
            self.status = Some("nothing to store: the response is not JSON".to_string());
            return;
        };
        let operation = outcome.operation.clone();
        let source = format!("{operation} response");
        let payload = match &value {
            Value::Object(map) => map.get("data").filter(|data| data.is_object()),
            _ => None,
        };
        let mut stored = 0;
        let mut censored = 0;
        match payload.unwrap_or(&value) {
            Value::Object(map) => {
                for (name, value) in map {
                    if is_censored(value) {
                        censored += 1;
                        continue;
                    }
                    self.vars.store(name, value.clone(), source.clone());
                    stored += 1;
                }
            }
            other if is_censored(other) => censored = 1,
            other => {
                self.vars.store("response", other.clone(), source);
                stored = 1;
            }
        }
        self.status = Some(match (stored, censored) {
            (0, 0) => "nothing stored: the response has no fields".to_string(),
            (0, _) => format!(
                "nothing stored: {censored} value(s) were censored; capture it in the operation"
            ),
            (_, 0) => format!("stored {stored} variable(s) from {operation}"),
            _ => format!("stored {stored} variable(s), skipped {censored} censored"),
        });
    }

    pub(crate) fn resolved(&self) -> &Resolved {
        &self.resolved
    }

    pub(crate) fn selection(&self) -> Option<&str> {
        self.selected_operation()
    }

    /// Move the cursor down, stopping at the last visible operation.
    pub(crate) fn select_next(&mut self) {
        if !self.visible.is_empty() && self.selected + 1 < self.visible.len() {
            self.selected += 1;
        }
    }

    /// Move the cursor up, stopping at the first visible operation.
    pub(crate) fn select_previous(&mut self) {
        self.selected = self.selected.saturating_sub(1);
    }

    /// Enter filter mode with an empty query.
    pub(crate) fn enter_filter(&mut self) {
        self.filtering = true;
        self.filter.clear();
        self.refilter();
    }

    /// Leave filter mode, keeping the query (the tree stays narrowed).
    pub(crate) fn confirm_filter(&mut self) {
        self.filtering = false;
    }

    /// Leave filter mode and drop the query.
    pub(crate) fn clear_filter(&mut self) {
        self.filtering = false;
        self.filter.clear();
        self.refilter();
    }

    /// Append one character to the query and narrow the tree live.
    pub(crate) fn push_filter(&mut self, character: char) {
        self.filter.push(character);
        self.refilter();
    }

    /// Drop the query's last character and widen the tree live.
    pub(crate) fn pop_filter(&mut self) {
        self.filter.pop();
        self.refilter();
    }

    /// Ask for a run of the selection; sets the in-flight flag optimistically.
    pub(crate) fn begin_run(&mut self) -> Action {
        if self.running.is_some() {
            return Action::None;
        }
        match self.selected_operation().map(str::to_string) {
            Some(id) => {
                self.running = Some(id.clone());
                Action::Run(id)
            }
            None => Action::None,
        }
    }

    /// Cycle to the next user: anonymous, then each declared user in order.
    pub(crate) fn open_user_picker(&mut self) {
        let mut options: Vec<Option<String>> = vec![None];
        options.extend(self.resolved.users.keys().cloned().map(Some));
        self.picker = Some(Picker::new(options, self.user.as_deref()));
    }

    /// Move the picker's cursor down one row.
    pub(crate) fn picker_next(&mut self) {
        if let Some(picker) = self.picker.as_mut() {
            picker.next();
        }
    }

    /// Move the picker's cursor up one row.
    pub(crate) fn picker_previous(&mut self) {
        if let Some(picker) = self.picker.as_mut() {
            picker.previous();
        }
    }

    /// Adopt the row under the cursor as the run's identity and close.
    ///
    /// Returns the [`Action::SwitchUser`] the host forwards, with an empty
    /// name for the anonymous row.
    pub(crate) fn picker_confirm(&mut self) -> Action {
        let selected = self.picker.as_ref().and_then(Picker::selected);
        self.picker = None;
        if selected != self.user {
            // A value stored for one identity is not that identity's next run
            // (§7.10).
            self.vars = VarStore::new();
        }
        self.user = selected.clone();
        self.status = Some(match &selected {
            Some(name) => format!("user: {name}"),
            None => "user: anonymous".to_string(),
        });
        Action::SwitchUser(selected.unwrap_or_default())
    }

    /// Close the picker without changing the identity.
    pub(crate) fn picker_cancel(&mut self) {
        self.picker = None;
    }

    /// The open picker, if `u` opened one.
    #[must_use]
    pub fn picker(&self) -> Option<&Picker> {
        self.picker.as_ref()
    }

    /// Whether the user picker has the keyboard.
    #[must_use]
    pub fn picking(&self) -> bool {
        self.picker.is_some()
    }

    /// The next environment the manifest declares.
    ///
    /// The name is only *proposed*: switching needs the config re-resolved
    /// (and the environment's secrets reloaded), which the host does. The
    /// banner changes when [`App::apply_resolved`] succeeds, so an unknown
    /// environment never leaves the UI claiming to be somewhere it is not.
    pub(crate) fn next_env(&self) -> String {
        let names = self.environments();
        let current = names.iter().position(|name| *name == self.env).unwrap_or(0);
        names[(current + 1) % names.len()].clone()
    }

    /// The selectable environments: the declared ones, plus a synthetic
    /// `local` when the manifest declares none, plus the current name.
    fn environments(&self) -> Vec<String> {
        let mut names: Vec<String> = self.config.manifest.environments.keys().cloned().collect();
        if names.is_empty() {
            names.push("local".to_string());
        }
        if !names.contains(&self.env) {
            names.push(self.env.clone());
        }
        names
    }

    /// Recompute the visible list, keeping the selection on the same
    /// operation when it survives, and falling back to the first match.
    fn refilter(&mut self) {
        let previous = self.selected_operation().map(str::to_string);
        let needle = self.filter.to_lowercase();
        let mut visible = Vec::new();
        for group in &self.groups {
            for id in &group.operations {
                let keep = needle.is_empty()
                    || self
                        .config
                        .operations
                        .get(id)
                        .is_some_and(|operation| operation_matches(operation, &needle));
                if keep {
                    visible.push(id.clone());
                }
            }
        }
        self.visible = visible;
        self.selected = previous
            .and_then(|id| self.visible.iter().position(|visible| *visible == id))
            .unwrap_or(0);
        if let Some(body) = &mut self.body {
            body.set_filter(Some(&self.filter));
        }
    }
}

/// Turn a finished outcome into a [`BodyView`], keeping the distinction between
/// "empty", "not retained" and "not UTF-8" (§7.16).
fn body_of(outcome: &Outcome) -> BodyView {
    let content_type = outcome
        .headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
        .map(|(_, value)| value.as_str());
    match (&outcome.body, outcome.body_retained) {
        (Some(bytes), _) => BodyView::from_bytes(bytes, content_type),
        (None, false) => BodyView::not_retained(outcome.body_size),
        (None, true) => BodyView::from_bytes(&[], content_type),
    }
}

/// Whether the operation matches the filter: id, description or any tag,
/// case-insensitive.
fn operation_matches(operation: &Operation, needle: &str) -> bool {
    operation.id.to_lowercase().contains(needle)
        || operation
            .description
            .as_deref()
            .is_some_and(|description| description.to_lowercase().contains(needle))
        || operation
            .tags
            .iter()
            .any(|tag| tag.to_lowercase().contains(needle))
}

/// Group the operations by their file's parent directory, relative to the
/// config root, and sort each group by id.
fn group_operations(config: &Config) -> Vec<Group> {
    let mut grouped: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for id in config.operations.keys() {
        let name = config
            .operation_files
            .get(id)
            .and_then(|path| path.parent())
            .and_then(|parent| parent.strip_prefix(&config.root_dir).ok())
            .map(|relative| relative.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        grouped.entry(name).or_default().push(id.clone());
    }
    grouped
        .into_iter()
        .map(|(name, mut operations)| {
            operations.sort();
            Group { name, operations }
        })
        .collect()
}

/// Whether `value` (or anything inside it) came out of the redactor censored.
fn is_censored(value: &Value) -> bool {
    match value {
        Value::String(text) => testdet_core::redact::Redactor::is_censored(text),
        Value::Array(items) => items.iter().any(is_censored),
        Value::Object(map) => map.values().any(is_censored),
        Value::Null | Value::Bool(_) | Value::Number(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{app_for, fixture_env, fixture_graphql};
    use testdet_core::serde_json::json;

    /// The names of the editor's rows, in display order.
    fn row_names(app: &App) -> Vec<String> {
        app.editor()
            .expect("the editor is open")
            .rows
            .iter()
            .map(|row| row.name.clone())
            .collect()
    }

    /// The set a run would send, as the editor holds it.
    fn row_values(app: &App) -> BTreeMap<String, Value> {
        app.editor()
            .expect("the editor is open")
            .scratch_variables()
    }

    /// Put a buffer into the open prompt, as typing would.
    fn type_into(app: &mut App, mode: EditorMode) {
        app.editor.as_mut().expect("the editor is open").mode = mode;
    }

    fn open(fixture: &crate::test_support::Fixture) -> App {
        let mut app = app_for(fixture);
        app.open_variable_editor();
        app
    }

    #[test]
    fn v_opens_only_for_graphql() {
        let fixture = fixture_env("editor-http");
        let mut app = app_for(&fixture);

        app.open_variable_editor();

        assert!(app.editor().is_none(), "an HTTP request has no variables");
        assert!(
            app.status().unwrap_or_default().contains("HTTP request"),
            "the status says why: {:?}",
            app.status()
        );
    }

    #[test]
    fn editor_starts_from_default_variables_in_name_order() {
        let fixture = fixture_graphql("editor-default", true);
        let app = open(&fixture);
        let editor = app.editor().expect("the editor is open");

        assert_eq!(row_names(&app), ["filter"]);
        assert_eq!(editor.source, PresetChoice::Default);
        assert_eq!(editor.mode, EditorMode::Browse);
        assert!(editor.schema_present);
        assert!(editor.problems.is_empty());
        assert_eq!(row_values(&app)["filter"], json!({"tag": "new"}));
    }

    #[test]
    fn choosing_a_preset_copies_it_and_marks_source() {
        let fixture = fixture_graphql("editor-preset", true);
        let mut app = open(&fixture);

        app.choose_preset(PresetChoice::Preset("bob".to_string()));

        assert_eq!(
            row_values(&app)["filter"],
            json!({"tag": "bob", "limit": 5})
        );
        let editor = app.editor().expect("the editor is open");
        assert_eq!(editor.source, PresetChoice::Preset("bob".to_string()));
        assert_eq!(editor.title(), "Variables — preset: bob");
        assert!(!editor.scratch);
    }

    #[test]
    fn choosing_empty_clears_rows() {
        let fixture = fixture_graphql("editor-empty", true);
        let mut app = open(&fixture);

        app.choose_preset(PresetChoice::Empty);

        assert!(row_names(&app).is_empty());
        assert!(row_values(&app).is_empty());
    }

    #[test]
    fn editing_a_value_requires_strict_json() {
        let fixture = fixture_graphql("editor-json", true);
        let mut app = open(&fixture);

        app.start_edit_value();
        assert!(matches!(
            app.editor().expect("the editor is open").mode,
            EditorMode::EditValue { .. }
        ));

        // A bare word is not a string: the commit is refused, nothing changes.
        type_into(
            &mut app,
            EditorMode::EditValue {
                buffer: "abc".into(),
            },
        );
        assert!(!app.commit_buffer());
        assert!(
            app.status().unwrap_or_default().contains("not valid JSON"),
            "the status explains the refusal: {:?}",
            app.status()
        );
        assert_eq!(row_values(&app)["filter"], json!({"tag": "new"}));

        type_into(
            &mut app,
            EditorMode::EditValue {
                buffer: "\"abc\"".into(),
            },
        );
        assert!(app.commit_buffer());
        assert_eq!(row_values(&app)["filter"], json!("abc"));
        assert!(app.editor().expect("the editor is open").scratch);

        type_into(&mut app, EditorMode::EditValue { buffer: "5".into() });
        assert!(app.commit_buffer());
        assert_eq!(row_values(&app)["filter"], json!(5));
    }

    #[test]
    fn add_requires_a_unique_non_empty_name() {
        let fixture = fixture_graphql("editor-add", true);
        let mut app = open(&fixture);

        app.start_add();
        type_into(
            &mut app,
            EditorMode::AddName {
                buffer: "filter".into(),
            },
        );
        assert!(!app.commit_buffer());
        assert!(
            app.status()
                .unwrap_or_default()
                .contains("already a variable"),
            "a duplicate name is refused: {:?}",
            app.status()
        );

        type_into(
            &mut app,
            EditorMode::AddName {
                buffer: "  ".into(),
            },
        );
        assert!(!app.commit_buffer());
        assert!(app.status().unwrap_or_default().contains("needs a name"));

        type_into(
            &mut app,
            EditorMode::AddName {
                buffer: "limit".into(),
            },
        );
        assert!(
            !app.commit_buffer(),
            "a name still needs its value before the prompt closes"
        );
        assert_eq!(row_names(&app), ["filter"]);

        app.push_editor_char('5');
        assert!(app.commit_buffer());
        assert_eq!(row_names(&app), ["filter", "limit"]);
        assert_eq!(app.editor().expect("the editor is open").selected, 1);
    }

    #[test]
    fn delete_removes_without_confirmation_and_clamps_selection() {
        let fixture = fixture_graphql("editor-delete", true);
        let mut app = open(&fixture);

        app.start_delete();
        assert!(row_names(&app).is_empty());
        let editor = app.editor().expect("the editor is open");
        assert_eq!(editor.selected, 0);
        assert!(editor.scratch);

        // Two rows, the last selected: deleting it clamps onto the one left.
        app.choose_preset(PresetChoice::Default);
        app.start_add();
        type_into(
            &mut app,
            EditorMode::AddName {
                buffer: "limit".into(),
            },
        );
        app.commit_buffer();
        app.push_editor_char('2');
        assert!(app.commit_buffer());
        assert_eq!(app.editor().expect("the editor is open").selected, 1);

        app.start_delete();
        assert_eq!(row_names(&app), ["filter"]);
        assert_eq!(app.editor().expect("the editor is open").selected, 0);
    }

    #[test]
    fn closing_the_editor_discards_scratch_and_reopening_resets_to_default() {
        let fixture = fixture_graphql("editor-discard", true);
        let mut app = open(&fixture);

        type_into(&mut app, EditorMode::EditValue { buffer: "5".into() });
        assert!(app.commit_buffer());
        assert!(row_values(&app)["filter"] == json!(5));

        app.close_editor();
        assert!(app.editor().is_none());

        app.open_variable_editor();
        assert_eq!(row_values(&app)["filter"], json!({"tag": "new"}));
        assert!(!app.editor().expect("the editor is open").scratch);
    }

    #[test]
    fn tree_enter_still_runs_default_variables_after_preset_choice() {
        let fixture = fixture_graphql("editor-enter", true);
        let mut app = open(&fixture);
        app.choose_preset(PresetChoice::Preset("bob".to_string()));
        app.close_editor();

        let action = keys::handle_key(
            &mut app,
            crossterm::event::KeyEvent::new(
                crossterm::event::KeyCode::Enter,
                crossterm::event::KeyModifiers::NONE,
            ),
        );

        assert_eq!(action, Action::Run("listProducts".to_string()));
        assert_eq!(app.running_operation(), Some("listProducts"));
    }

    #[test]
    fn live_validation_marks_wrong_type_rows() {
        let fixture = fixture_graphql("editor-validate", true);
        let mut app = open(&fixture);

        type_into(
            &mut app,
            EditorMode::EditValue {
                buffer: r#"{"tag": "bob", "limit": "5"}"#.into(),
            },
        );
        assert!(app.commit_buffer());

        let editor = app.editor().expect("the editor is open");
        assert!(!editor.problems.is_empty(), "the schema rejects `limit`");
        let problem = editor.problem_for("filter").expect("the row is marked");
        assert_eq!(
            problem.path,
            ["filter", "limit"],
            "the problem names the field"
        );
        assert!(
            problem.message.contains("Int"),
            "the problem names the type"
        );
        assert!(!editor.can_run());
    }

    #[test]
    fn live_validation_without_schema_only_checks_json() {
        let fixture = fixture_graphql("editor-noschema", false);
        let mut app = open(&fixture);
        assert!(!app.editor().expect("the editor is open").schema_present);

        type_into(
            &mut app,
            EditorMode::EditValue {
                buffer: r#"{"limit": "5"}"#.into(),
            },
        );
        assert!(app.commit_buffer());

        assert!(
            app.editor()
                .expect("the editor is open")
                .problems
                .is_empty(),
            "without a schema only the JSON parse is checked"
        );
    }

    #[test]
    fn run_scratch_is_blocked_while_problems_exist() {
        let fixture = fixture_graphql("editor-blocked", true);
        let mut app = open(&fixture);
        type_into(
            &mut app,
            EditorMode::EditValue {
                buffer: r#"{"tag": "bob", "limit": "5"}"#.into(),
            },
        );
        app.commit_buffer();

        let action = app.run_scratch();

        assert_eq!(action, Action::None);
        assert_eq!(app.status(), Some("fix variables before running"));
        assert!(app.running_operation().is_none(), "nothing was started");
    }
}
