//! The keymap: one function that turns a key press into an [`Action`].

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use crate::app::{Action, App};

/// Interpret `key` against `app`, applying the state change it can make and
/// returning the action the caller may forward.
///
/// The user picker is modal: while it is open the arrow keys (or `j`/`k`) move
/// the cursor, `Enter` adopts the identity and `Esc` closes it untouched.
/// While the filter prompt is open every printable character is part of the
/// query — `q` types a `q` instead of quitting — and `Esc` closes the prompt.
/// Everywhere else: `Enter` runs the selection, `Esc` cancels an in-flight run
/// (and does nothing when idle), `u` opens the user picker, `e` switches
/// environments,
/// `s` stores the response's fields as variables, `c` collapses or expands the
/// body, `Tab`/`Shift-Tab` cycle the response tabs, `/` opens the filter, `q`
/// quits, and the arrow keys or `j`/`k` move the cursor.
pub(crate) fn handle_key(app: &mut App, key: KeyEvent) -> Action {
    if key.kind == KeyEventKind::Release {
        return Action::None;
    }
    // Ctrl-R runs the scratch set, and must be read before the modifier guard
    // below swallows every control chord.
    if key.code == KeyCode::Char('r')
        && key.modifiers.contains(KeyModifiers::CONTROL)
        && app.editing_variables()
    {
        app.commit_buffer();
        return app.run_scratch();
    }
    if key
        .modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
    {
        return Action::None;
    }

    if app.picking() {
        return match key.code {
            KeyCode::Esc => {
                app.picker_cancel();
                Action::None
            }
            KeyCode::Enter => app.picker_confirm(),
            KeyCode::Down | KeyCode::Char('j') => {
                app.picker_next();
                Action::None
            }
            KeyCode::Up | KeyCode::Char('k') => {
                app.picker_previous();
                Action::None
            }
            _ => Action::None,
        };
    }

    if app.filtering() {
        return match key.code {
            KeyCode::Esc => {
                app.clear_filter();
                Action::Filter(String::new())
            }
            KeyCode::Enter => {
                app.confirm_filter();
                Action::Filter(app.filter().to_string())
            }
            KeyCode::Backspace => {
                app.pop_filter();
                Action::Filter(app.filter().to_string())
            }
            KeyCode::Char(character) => {
                app.push_filter(character);
                Action::Filter(app.filter().to_string())
            }
            _ => Action::None,
        };
    }

    if app.editing_variables() {
        return editor_key(app, key.code);
    }

    match key.code {
        KeyCode::Char('q') => Action::Quit,
        KeyCode::Esc if app.is_running() => Action::Cancel,
        KeyCode::Esc => Action::None,
        KeyCode::Enter => app.begin_run(),
        KeyCode::Char('u') => {
            app.open_user_picker();
            Action::None
        }
        // Switching re-resolves the config and swaps the session while a
        // request is in flight: the cancelled run would then report into the
        // new environment (§7.10).
        KeyCode::Char('e') => {
            if app.is_running() {
                app.report("cannot switch environment while a run is in flight");
                Action::None
            } else {
                Action::SwitchEnv(app.next_env())
            }
        }
        KeyCode::Char('v') => {
            app.open_variable_editor();
            Action::None
        }
        KeyCode::Char('s') => {
            app.store_selection();
            Action::StoreVar
        }
        KeyCode::Char('c') => {
            app.toggle_collapse();
            Action::None
        }
        KeyCode::Tab => {
            app.next_tab();
            Action::None
        }
        KeyCode::BackTab => {
            app.previous_tab();
            Action::None
        }
        KeyCode::Char('/') => {
            app.enter_filter();
            Action::Filter(String::new())
        }
        KeyCode::Down | KeyCode::Char('j') => {
            app.select_next();
            Action::None
        }
        KeyCode::Up | KeyCode::Char('k') => {
            app.select_previous();
            Action::None
        }
        _ => Action::None,
    }
}

/// The variable editor's keys: prompts first, then the preset picker, then browse.
///
/// A prompt is strict: `q` types a `q`, and every key but `Backspace`, `Enter`,
/// `Esc` and `Ctrl-R` is swallowed so a stray key never changes the set.
fn editor_key(app: &mut App, code: KeyCode) -> Action {
    if app.editor().is_some_and(|editor| editor.is_typing()) {
        return match code {
            KeyCode::Char(character) => {
                app.push_editor_char(character);
                Action::None
            }
            KeyCode::Backspace => {
                app.pop_editor_char();
                Action::None
            }
            KeyCode::Enter => {
                app.commit_buffer();
                Action::None
            }
            KeyCode::Esc => {
                app.cancel_editor_mode();
                Action::None
            }
            _ => Action::None,
        };
    }

    if app.editor().is_some_and(|editor| editor.picker.is_some()) {
        return match code {
            KeyCode::Esc => {
                app.preset_picker_cancel();
                Action::None
            }
            KeyCode::Enter => {
                app.preset_picker_confirm();
                Action::None
            }
            KeyCode::Down | KeyCode::Char('j') => {
                app.preset_picker_next();
                Action::None
            }
            KeyCode::Up | KeyCode::Char('k') => {
                app.preset_picker_previous();
                Action::None
            }
            _ => Action::None,
        };
    }

    match code {
        KeyCode::Esc => {
            app.close_editor();
            Action::None
        }
        KeyCode::Enter => {
            app.start_edit_value();
            Action::None
        }
        KeyCode::Char('a') => {
            app.start_add();
            Action::None
        }
        KeyCode::Char('d') => {
            app.start_delete();
            Action::None
        }
        KeyCode::Char('p') => {
            app.open_preset_picker();
            Action::None
        }
        KeyCode::Char('q') => Action::Quit,
        KeyCode::Down | KeyCode::Char('j') => {
            app.move_row(1);
            Action::None
        }
        KeyCode::Up | KeyCode::Char('k') => {
            app.move_row(-1);
            Action::None
        }
        _ => Action::None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    use crate::test_support::{app_for, fixture_graphql};
    use crate::variables::EditorMode;
    use testdet_core::serde_json::json;

    fn open_editor() -> App {
        let fixture = fixture_graphql("keys-editor", true);
        let mut app = app_for(&fixture);
        press(&mut app, KeyCode::Char('v'));
        assert!(app.editing_variables(), "`v` opens the editor");
        app
    }

    fn press(app: &mut App, code: KeyCode) -> Action {
        handle_key(app, KeyEvent::new(code, KeyModifiers::NONE))
    }

    fn press_ctrl_r(app: &mut App) -> Action {
        handle_key(
            app,
            KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL),
        )
    }

    #[test]
    fn ctrl_r_returns_run_with_variables_with_the_scratch_set() {
        let mut app = open_editor();

        let action = press_ctrl_r(&mut app);

        let Action::RunWithVariables(operation, variables) = action else {
            panic!("Ctrl-R runs the scratch set, got {action:?}");
        };
        assert_eq!(operation, "listProducts");
        assert_eq!(
            variables,
            BTreeMap::from([("filter".to_string(), json!({"tag": "new"}))])
        );
        assert_eq!(app.running_operation(), Some("listProducts"));
    }

    #[test]
    fn ctrl_r_is_ignored_without_an_editor() {
        let fixture = fixture_graphql("keys-noeditor", true);
        let mut app = app_for(&fixture);

        assert_eq!(press_ctrl_r(&mut app), Action::None);
        assert!(app.running_operation().is_none());
    }

    #[test]
    fn ctrl_r_commits_a_valid_buffer_first() {
        let mut app = open_editor();
        press(&mut app, KeyCode::Enter);
        app.editor.as_mut().expect("the editor is open").mode = EditorMode::EditValue {
            buffer: r#"{"tag": "bob"}"#.into(),
        };

        let action = press_ctrl_r(&mut app);

        let Action::RunWithVariables(_, variables) = action else {
            panic!("a valid buffer is committed, got {action:?}");
        };
        assert_eq!(variables["filter"], json!({"tag": "bob"}));
    }

    #[test]
    fn ctrl_r_does_not_run_an_invalid_buffer() {
        let mut app = open_editor();
        press(&mut app, KeyCode::Enter);
        app.editor.as_mut().expect("the editor is open").mode = EditorMode::EditValue {
            buffer: "abc".into(),
        };

        assert_eq!(press_ctrl_r(&mut app), Action::None);
        assert!(
            app.status().unwrap_or_default().contains("not valid JSON"),
            "the refusal survives: {:?}",
            app.status()
        );
        assert!(app.running_operation().is_none(), "nothing was started");
        assert!(matches!(
            app.editor().expect("the editor is open").mode,
            EditorMode::EditValue { .. }
        ));
    }

    #[test]
    fn esc_closes_the_editor_and_discards_scratch() {
        let mut app = open_editor();
        press(&mut app, KeyCode::Enter);
        app.editor.as_mut().expect("the editor is open").mode =
            EditorMode::EditValue { buffer: "5".into() };
        press(&mut app, KeyCode::Enter);

        press(&mut app, KeyCode::Esc);

        assert!(!app.editing_variables(), "Esc closes the editor");
    }

    #[test]
    fn q_quits_in_browse_mode_and_types_in_edit_mode() {
        let mut app = open_editor();

        press(&mut app, KeyCode::Enter);
        assert_eq!(press(&mut app, KeyCode::Char('q')), Action::None);
        let mode = app.editor().expect("the editor is open").mode.clone();
        let EditorMode::EditValue { buffer } = mode else {
            panic!("a prompt has the keyboard, got {mode:?}");
        };
        assert!(buffer.ends_with('q'), "`q` is part of the value: {buffer}");

        press(&mut app, KeyCode::Esc);
        assert_eq!(press(&mut app, KeyCode::Char('q')), Action::Quit);
    }
}
