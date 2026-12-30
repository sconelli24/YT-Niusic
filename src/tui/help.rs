//! Atajos de teclado: la línea inferior, según lo que se esté viendo, y la lista completa (`?`).

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};
use unicode_width::UnicodeWidthStr;

use super::render::{AMBER_BRIGHT, AMBER_DIM, AMBER_MAIN, BG_PANEL};
use super::{FocusPane, InputMode, LibrarySection, Tab, TuiApp};

type Key = (&'static str, &'static str);

/// Siempre visibles, aunque el resto no entre.
const ALWAYS: [Key; 2] = [("?", "All keys"), ("q", "Quit")];

const HELP_LEFT: &[(&str, &[Key])] = &[
    (
        "PLAYBACK",
        &[
            ("Space", "Play / pause"),
            ("n / p", "Next / previous"),
            ("← / →", "Seek 10 seconds"),
            ("+ / -", "Volume"),
            ("f / D", "Like / dislike"),
            ("a", "Autoplay on / off"),
        ],
    ),
    (
        "QUEUE",
        &[("e", "Add selected song"), ("d", "Remove from queue")],
    ),
];
const HELP_RIGHT: &[(&str, &[Key])] = &[
    (
        "NAVIGATION",
        &[
            ("/", "Search"),
            ("1 - 5", "Switch tab"),
            ("v", "Cover and lyrics"),
            ("Tab", "Catalog / queue"),
            ("↑ / ↓", "Move"),
            ("Enter", "Play or open"),
            ("Esc", "Go back"),
        ],
    ),
    (
        "LIBRARY",
        &[
            ("h / l", "History / liked"),
            ("b / m", "Albums / playlists"),
        ],
    ),
];

impl TuiApp {
    fn context_keys(&self) -> Vec<Key> {
        match self.input_mode {
            InputMode::Search => return vec![("Enter", "Search"), ("Esc", "Cancel")],
            InputMode::PasteCookie => return vec![("Enter", "Save"), ("Esc", "Cancel")],
            InputMode::Help => return vec![("Any key", "Close help")],
            InputMode::Normal => {}
        }

        let mut keys = Vec::new();
        if self.player_view {
            let cover_mode = if self.settings.cover_in_color {
                "Amber cover"
            } else {
                "Color cover"
            };
            return vec![
                ("Esc", "Back"),
                ("↑/↓", "Scroll"),
                ("c", cover_mode),
                ("Space", "Pause"),
                ("n/p", "Next/Prev"),
                ("f", "Like"),
            ];
        }
        if self.focus == FocusPane::Queue {
            keys.extend([("Enter", "Play"), ("d", "Remove"), ("Tab", "Catalog")]);
        } else if self.selected_album.is_some() {
            keys.extend([("Esc", "Back"), ("Enter", "Play"), ("e", "Queue")]);
        } else if self.visible_artist().is_some() {
            keys.extend([("Esc", "Back"), ("Enter", "Play/Open"), ("e", "Queue")]);
        } else {
            match self.tab {
                Tab::Songs => keys.extend([("/", "Search"), ("Enter", "Play"), ("e", "Queue")]),
                Tab::Albums | Tab::Artists => keys.extend([("/", "Search"), ("Enter", "Open")]),
                Tab::Library => {
                    keys.extend([
                        ("h", "History"),
                        ("l", "Liked"),
                        ("b", "Albums"),
                        ("m", "Playlists"),
                    ]);
                    keys.push(match self.library_section {
                        LibrarySection::History | LibrarySection::Liked => ("Enter", "Play"),
                        LibrarySection::SavedAlbums | LibrarySection::Playlists => {
                            ("Enter", "Open")
                        }
                    });
                }
                Tab::Auth => keys.push(("1-5", "Tabs")),
            }
        }
        if self.player.queue().current().is_some() {
            keys.extend([("Space", "Pause"), ("v", "Lyrics"), ("n/p", "Next/Prev")]);
            keys.push(("f", "Like"));
        }
        if self.focus == FocusPane::Catalog && self.tab != Tab::Auth {
            keys.extend([("Tab", "Queue pane"), ("1-5", "Tabs")]);
        }
        keys
    }

    pub(super) fn draw_help_line(&self, frame: &mut Frame, area: Rect) {
        let always: &[Key] = if self.input_mode == InputMode::Normal {
            &ALWAYS
        } else {
            &[]
        };
        let keys = fit_keys(&self.context_keys(), always, area.width as usize);
        let spans: Vec<Span> = keys
            .into_iter()
            .flat_map(|(key, action)| {
                [
                    Span::styled(format!(" [{key}]"), Style::default().fg(AMBER_MAIN)),
                    Span::styled(format!(" {action} "), Style::default().fg(AMBER_DIM)),
                ]
            })
            .collect();
        frame.render_widget(Paragraph::new(Line::from(spans)), area);
    }

    pub(super) fn draw_help_popup(&self, frame: &mut Frame, area: Rect) {
        let left = help_column(HELP_LEFT);
        let right = help_column(HELP_RIGHT);
        let height = (left.len().max(right.len()) as u16 + 2).min(area.height);
        let width = 72.min(area.width);
        let popup = Rect::new(
            area.x + (area.width - width) / 2,
            area.y + (area.height - height) / 2,
            width,
            height,
        );
        let block = Block::default()
            .title(Span::styled(
                " [ KEYBOARD SHORTCUTS ] ",
                Style::default()
                    .fg(AMBER_BRIGHT)
                    .add_modifier(Modifier::BOLD),
            ))
            .borders(Borders::ALL)
            .border_style(Style::default().fg(AMBER_MAIN))
            .style(Style::default().bg(BG_PANEL));
        let inner = block.inner(popup);
        let half = inner.width / 2;

        frame.render_widget(Clear, popup);
        frame.render_widget(block, popup);
        frame.render_widget(
            Paragraph::new(left),
            Rect::new(inner.x, inner.y, half, inner.height),
        );
        frame.render_widget(
            Paragraph::new(right),
            Rect::new(inner.x + half, inner.y, inner.width - half, inner.height),
        );
    }
}

/// Atajos que entran en `width` columnas, por orden de importancia y con `always` al final.
fn fit_keys(keys: &[Key], always: &[Key], width: usize) -> Vec<Key> {
    let size = |(key, action): &Key| key.width() + action.width() + 5;
    let mut free = width.saturating_sub(always.iter().map(size).sum());
    let mut fitted: Vec<Key> = keys
        .iter()
        .take_while(|key| {
            let fits = size(key) <= free;
            free = free.saturating_sub(size(key));
            fits
        })
        .copied()
        .collect();
    fitted.extend(always);
    fitted
}

fn help_column(sections: &[(&'static str, &[Key])]) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    for (title, keys) in sections {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            format!("  {title}"),
            Style::default()
                .fg(AMBER_BRIGHT)
                .add_modifier(Modifier::BOLD),
        )));
        for (key, action) in *keys {
            lines.push(Line::from(vec![
                Span::styled(format!("  {key:<8}"), Style::default().fg(AMBER_MAIN)),
                Span::styled(*action, Style::default().fg(AMBER_DIM)),
            ]));
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn narrow_windows_drop_the_least_important_keys_first() {
        let keys = [("/", "Search"), ("Enter", "Play"), ("e", "Queue")];
        let all = fit_keys(&keys, &ALWAYS, 100);
        assert_eq!(all.len(), 5);

        let some = fit_keys(&keys, &ALWAYS, 45);
        assert_eq!(some[0], keys[0]);
        assert!(some.len() < 5);
        assert!(some.ends_with(&ALWAYS));
        let used: usize = some.iter().map(|(k, a)| k.width() + a.width() + 5).sum();
        assert!(used <= 45);
    }
}
