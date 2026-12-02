//! The user picker: a modal overlay listing every user a run can act as.
//!
//! `u` opens it, the arrow keys (or `j`/`k`) move, `Enter` selects and `Esc`
//! cancels. The list is `anonymous` first, then the users `users.yaml`
//! declares, so a run can always go back to having no identity. The overlay
//! only draws; the state lives in [`App::picker`](crate::App).

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, List, ListItem, ListState};

use crate::app::App;

/// The open picker: its options and the cursor into them.
///
/// `None` in an option is the anonymous identity, which is why the list is
/// `Vec<Option<String>>` rather than names with a sentinel.
#[derive(Debug, Clone)]
pub struct Picker {
    pub(crate) options: Vec<Option<String>>,
    pub(crate) cursor: usize,
}

impl Picker {
    /// A picker over `options`, with the cursor on `current`.
    #[must_use]
    pub(crate) fn new(options: Vec<Option<String>>, current: Option<&str>) -> Self {
        let cursor = options
            .iter()
            .position(|option| option.as_deref() == current)
            .unwrap_or(0);
        Self { options, cursor }
    }

    /// Every selectable identity, `anonymous` first.
    #[must_use]
    pub fn options(&self) -> &[Option<String>] {
        &self.options
    }

    /// The index of the row under the cursor.
    #[must_use]
    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// The label shown for the row under the cursor.
    #[must_use]
    pub fn selected(&self) -> Option<String> {
        self.options.get(self.cursor).cloned().flatten()
    }

    /// Move down one row, stopping at the last.
    pub(crate) fn next(&mut self) {
        if self.cursor + 1 < self.options.len() {
            self.cursor += 1;
        }
    }

    /// Move up one row, stopping at the first.
    pub(crate) fn previous(&mut self) {
        self.cursor = self.cursor.saturating_sub(1);
    }
}

/// Draw the picker centred over `area`, over the frame already drawn.
pub(crate) fn draw(app: &App, frame: &mut Frame<'_>, area: Rect) {
    let Some(picker) = app.picker() else {
        return;
    };

    let height = u16::try_from(picker.options.len())
        .unwrap_or(u16::MAX)
        .saturating_add(2);
    let width = 34.min(area.width);
    let popup = centered(area, width, height);
    frame.render_widget(Clear, popup);

    let items: Vec<ListItem> = picker
        .options
        .iter()
        .map(|option| {
            let label = option.clone().unwrap_or_else(|| "anonymous".to_string());
            ListItem::new(Line::from(Span::raw(label)))
        })
        .collect();

    let mut state = ListState::default();
    state.select(Some(picker.cursor));

    let list = List::new(items)
        .block(
            Block::bordered()
                .title("user · Enter select · Esc cancel")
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

/// A `width` × `height` rectangle centred in `area`, clamped to it.
pub(crate) fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let x = area.x + area.width.saturating_sub(width) / 2;
    let y = area.y + area.height.saturating_sub(height) / 2;
    Rect {
        x,
        y,
        width: width.min(area.width),
        height: height.min(area.height),
    }
}
