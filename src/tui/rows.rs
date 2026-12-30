//! Filas de las listas: número, título, detalle (artista, tipo…) y un dato a la derecha.

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::ListItem;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use super::render::{AMBER_BRIGHT, AMBER_DIM, AMBER_MAIN, format_secs};
use crate::ytm::{LikeStatus, Track};

/// Por debajo de este ancho, título y detalle van seguidos en lugar de en columnas.
const MIN_WIDTH_FOR_COLUMNS: usize = 40;

#[derive(Default)]
pub(super) struct Row<'a> {
    /// `None` para accesos que no son un elemento numerado.
    pub index: Option<usize>,
    pub playing: bool,
    pub rating: Option<LikeStatus>,
    pub main: &'a str,
    pub detail: &'a str,
    pub right: String,
}

impl<'a> Row<'a> {
    pub(super) fn track(
        index: usize,
        track: &'a Track,
        playing: bool,
        rating: Option<LikeStatus>,
    ) -> Self {
        Self {
            index: Some(index),
            playing,
            rating,
            main: &track.title,
            detail: &track.artist,
            right: track
                .duration_secs
                .map_or_else(|| "--:--".to_string(), format_secs),
        }
    }
}

pub(super) fn list_items(rows: &[Row<'_>], width: usize) -> Vec<ListItem<'static>> {
    row_lines(rows, width)
        .into_iter()
        .map(ListItem::new)
        .collect()
}

fn row_lines(rows: &[Row<'_>], width: usize) -> Vec<Line<'static>> {
    let last = rows.iter().filter_map(|r| r.index).max().unwrap_or(0);
    let digits = last.to_string().len().max(2);
    let right_width = rows.iter().map(|r| r.right.width()).max().unwrap_or(0);
    // "▶ " + número + espacio + calificación ... + 2 espacios + dato de la derecha
    let content = width.saturating_sub(2 + digits + 1 + 2 + 2 + right_width);

    rows.iter()
        .map(|row| {
            let cursor = if row.playing { "▶" } else { " " };
            let index = match row.index {
                Some(i) => format!("{i:0digits$}"),
                None => format!("{:>digits$}", "»"),
            };
            let rating = match row.rating {
                Some(LikeStatus::Like) => "♥ ",
                Some(LikeStatus::Dislike) => "✕ ",
                _ => "  ",
            };
            let (main, detail) = if row.detail.is_empty() {
                (pad(row.main, content), String::new())
            } else if content >= MIN_WIDTH_FOR_COLUMNS {
                let main_width = content * 3 / 5;
                (
                    format!("{}  ", pad(row.main, main_width)),
                    pad(row.detail, content - main_width - 2),
                )
            } else {
                join_label(row.main, row.detail, content)
            };

            let main_style = if row.playing || row.index.is_none() {
                Style::default()
                    .fg(AMBER_BRIGHT)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(AMBER_MAIN)
            };
            let dim = Style::default().fg(AMBER_DIM);
            Line::from(vec![
                Span::styled(
                    format!("{cursor} {index} "),
                    if row.playing { main_style } else { dim },
                ),
                Span::styled(rating, Style::default().fg(AMBER_BRIGHT)),
                Span::styled(main, main_style),
                Span::styled(detail, dim),
                Span::styled(format!("  {:>right_width$}", row.right), dim),
            ])
        })
        .collect()
}

/// «título — detalle» en exactamente `width` columnas, partido para darle un color a cada parte.
pub(super) fn join_label(main: &str, detail: &str, width: usize) -> (String, String) {
    let main = truncate_str(main, width);
    let rest = width - main.width();
    (main, pad(&format!(" — {detail}"), rest))
}

/// Recorta o completa con espacios hasta ocupar exactamente `width` columnas.
fn pad(s: &str, width: usize) -> String {
    let mut out = truncate_str(s, width);
    out.push_str(&" ".repeat(width.saturating_sub(out.width())));
    out
}

pub(super) fn truncate_str(s: &str, max_cols: usize) -> String {
    if s.width() <= max_cols {
        return s.to_string();
    }
    if max_cols == 0 {
        return String::new();
    }

    let budget = max_cols - 1;
    let mut out = String::new();
    let mut used = 0usize;
    for ch in s.chars() {
        let cw = ch.width().unwrap_or(0);
        if used + cw > budget {
            break;
        }
        out.push(ch);
        used += cw;
    }
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row<'a>(index: usize, main: &'a str, detail: &'a str, right: &str) -> Row<'a> {
        Row {
            index: Some(index),
            main,
            detail,
            right: right.to_string(),
            ..Row::default()
        }
    }

    fn sample_rows() -> Vec<Row<'static>> {
        vec![
            row(1, "Obsessed", "Ayumu Imazu", "04:05"),
            Row {
                rating: Some(LikeStatus::Like),
                playing: true,
                ..row(2, "絆ノ奇跡", "THE FIRST TAKE", "04:44")
            },
            row(
                120,
                "【Cover】シルシ／LiSA Covered by ハコニワリリィ feat. MARUMOCHI",
                "MARUMOCHI from HoneyWorks and a very long list of guests",
                "1:05:12",
            ),
            Row {
                main: "ALL SONGS",
                ..Row::default()
            },
        ]
    }

    /// Columna en la que empieza `needle`.
    fn column(line: &str, needle: &str) -> usize {
        line[..line.find(needle).unwrap()].width()
    }

    #[test]
    fn columns_align_across_scripts_ratings_and_index_sizes() {
        let lines: Vec<String> = row_lines(&sample_rows(), 80)
            .iter()
            .map(Line::to_string)
            .collect();
        for line in &lines {
            assert_eq!(line.width(), 80, "{line:?}");
        }
        assert_eq!(column(&lines[0], "Ayumu"), column(&lines[1], "THE FIRST"));
        assert_eq!(column(&lines[0], "Ayumu"), column(&lines[2], "MARUMOCHI from"));
        assert!(lines[0].ends_with("  04:05"));
        assert!(lines[2].ends_with(" 1:05:12"));
        assert_eq!(lines[2].matches('…').count(), 2);
    }

    #[test]
    fn narrow_lists_join_title_and_artist() {
        let lines = row_lines(&sample_rows(), 40);
        assert!(lines[0].to_string().contains("Obsessed — Ayumu"));
        for line in &lines {
            assert_eq!(line.width(), 40, "{line:?}");
        }
    }

    #[test]
    fn tiny_widths_do_not_panic() {
        for width in 0..30 {
            row_lines(&sample_rows(), width);
        }
    }

    #[test]
    fn truncate_str_respects_display_columns() {
        // Cada carácter japonés ocupa 2 columnas: "幾田りら" = 8
        assert_eq!(truncate_str("幾田りら", 8), "幾田りら");
        let t = truncate_str("幾田りら - スパークル", 8);
        assert!(t.width() <= 8);
        assert!(t.ends_with('…'));
        assert_eq!(truncate_str("幾田りら", 1), "…");
        assert_eq!(truncate_str("幾田りら", 0), "");
    }
}
