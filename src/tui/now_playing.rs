//! Pantalla de la canción que suena: portada y letra.

use crossterm::event::{KeyCode, KeyEvent};
use image::imageops::{self, FilterType};
use image::{Rgb, RgbImage};
use ratatui::Frame;
use ratatui::layout::{Margin, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use super::render::{AMBER_BRIGHT, AMBER_DIM, AMBER_MAIN, BG_PANEL};
use super::rows::truncate_str;
use super::{AsyncEvent, TuiApp, error_text};
use crate::cover::fetch_cover;
use crate::ytm::Lyrics;

/// Por debajo de este ancho no se dibuja la portada, para dejarle lugar a la letra.
const MIN_WIDTH_FOR_COVER: u16 = 50;
const PAGE_LINES: isize = 10;

/// Tono de la portada en modo ámbar, de las sombras a las luces.
const AMBER_RAMP: [[f32; 3]; 3] = [
    [17.0, 13.0, 8.0],
    [214.0, 140.0, 34.0],
    [255.0, 226.0, 160.0],
];

enum Loadable<T> {
    Loading,
    Missing(&'static str),
    Ready(T),
}

/// Lo que se descarga aparte para la canción actual.
pub(super) struct NowPlaying {
    track_id: String,
    cover_url: Option<String>,
    cover: Loadable<Cover>,
    lyrics: Loadable<Lyrics>,
    scroll: usize,
}

#[cfg(test)]
impl NowPlaying {
    pub(super) fn is_ready(&self) -> bool {
        matches!(self.cover, Loadable::Ready(_)) && matches!(self.lyrics, Loadable::Ready(_))
    }
}

struct Cover {
    original: RgbImage,
    /// Copia al tamaño en que se dibujó por última vez.
    scaled: RgbImage,
}

impl TuiApp {
    pub(super) fn open_player_view(&mut self) {
        self.player_view = true;
        self.refresh_now_playing();
    }

    /// Pide portada y letra si la pantalla está abierta y la canción cambió.
    pub(super) fn refresh_now_playing(&mut self) {
        if !self.player_view {
            return;
        }
        let Some(track) = self.player.queue().current() else {
            self.now_playing = None;
            return;
        };
        let previous = self.now_playing.take();
        if previous.as_ref().is_some_and(|p| p.track_id == track.id) {
            self.now_playing = previous;
            return;
        }

        // Las canciones de un mismo disco comparten portada
        let same_cover = previous.filter(|p| p.cover_url == track.cover_url);
        let cover = match (same_cover, &track.cover_url) {
            (Some(p), _) => p.cover,
            (None, None) => Loadable::Missing("NO COVER"),
            (None, Some(url)) => {
                let (url, tx) = (url.clone(), self.tx.clone());
                tokio::spawn(async move {
                    let result = fetch_cover(&url).await.map_err(error_text);
                    let _ = tx.send(AsyncEvent::CoverLoaded { url, result });
                });
                Loadable::Loading
            }
        };

        let (track_id, ytm, tx) = (track.id.clone(), self.ytm.clone(), self.tx.clone());
        self.now_playing = Some(NowPlaying {
            track_id: track_id.clone(),
            cover_url: track.cover_url.clone(),
            cover,
            lyrics: Loadable::Loading,
            scroll: 0,
        });
        tokio::spawn(async move {
            let result = ytm.get_lyrics(&track_id).await.map_err(error_text);
            let _ = tx.send(AsyncEvent::LyricsLoaded { track_id, result });
        });
    }

    pub(super) fn on_cover_loaded(&mut self, url: &str, result: Result<RgbImage, String>) {
        if let Some(view) = &mut self.now_playing
            && view.cover_url.as_deref() == Some(url)
        {
            view.cover = match result {
                Ok(original) => Loadable::Ready(Cover {
                    original,
                    scaled: RgbImage::new(0, 0),
                }),
                Err(_) => Loadable::Missing("NO COVER"),
            };
        }
    }

    pub(super) fn on_lyrics_loaded(
        &mut self,
        track_id: &str,
        result: Result<Option<Lyrics>, String>,
    ) {
        if let Some(view) = &mut self.now_playing
            && view.track_id == track_id
        {
            view.lyrics = match result {
                Ok(Some(lyrics)) => Loadable::Ready(lyrics),
                Ok(None) => Loadable::Missing("No lyrics available for this song."),
                Err(_) => Loadable::Missing("Could not load the lyrics."),
            };
        }
    }

    pub(super) fn scroll_lyrics(&mut self, delta: isize) {
        if let Some(view) = &mut self.now_playing {
            view.scroll = view.scroll.saturating_add_signed(delta);
        }
    }

    /// Teclas propias de la pantalla. Devuelve `false` si la tecla sigue su curso habitual.
    pub(super) fn handle_player_view_key(&mut self, key: KeyEvent) -> bool {
        match key.code {
            KeyCode::Esc | KeyCode::Backspace | KeyCode::Char('v') => self.player_view = false,
            KeyCode::Up | KeyCode::Char('k') => self.scroll_lyrics(-1),
            KeyCode::Down | KeyCode::Char('j') => self.scroll_lyrics(1),
            KeyCode::PageUp => self.scroll_lyrics(-PAGE_LINES),
            KeyCode::PageDown => self.scroll_lyrics(PAGE_LINES),
            KeyCode::Char('c') => {
                self.settings.cover_in_color = !self.settings.cover_in_color;
                self.paths.save_settings(&self.settings);
            }
            // Buscar o cambiar de pestaña lleva de vuelta a las listas
            KeyCode::Char('/' | 's' | '1'..='5') | KeyCode::F(1..=5) => {
                self.player_view = false;
                return false;
            }
            KeyCode::Left
            | KeyCode::Right
            | KeyCode::Char(' ' | 'n' | 'p' | '+' | '=' | '-' | 'a' | 'f' | 'L' | 'D' | 'u')
            | KeyCode::Char('q' | '?') => return false,
            // El resto actúa sobre listas que ahora no se ven
            _ => {}
        }
        true
    }

    pub(super) fn draw_now_playing(&mut self, frame: &mut Frame, area: Rect) {
        let mut block = Block::default()
            .title(Span::styled(
                " [ NOW PLAYING (ESC: BACK) ] ",
                Style::default()
                    .fg(AMBER_BRIGHT)
                    .add_modifier(Modifier::BOLD),
            ))
            .borders(Borders::ALL)
            .border_style(Style::default().fg(AMBER_MAIN))
            .style(Style::default().bg(BG_PANEL));
        let inner = block.inner(area).inner(Margin::new(1, 0));
        let dim = Style::default().fg(AMBER_DIM);

        let (Some(track), Some(view)) = (self.player.queue().current(), &mut self.now_playing)
        else {
            let hint = Line::styled("> Play any song to see its cover and lyrics.", dim);
            frame.render_widget(block, area);
            frame.render_widget(Paragraph::new(hint), inner);
            return;
        };

        let cover_width = if inner.width < MIN_WIDTH_FOR_COVER {
            0
        } else {
            (inner.height * 2).min(inner.width / 2)
        };
        let gap = if cover_width > 0 { 3 } else { 0 };
        let cover_area = Rect::new(inner.x, inner.y, cover_width, inner.height);
        let text_area = Rect::new(
            inner.x + cover_width + gap,
            inner.y,
            inner.width - cover_width - gap,
            inner.height,
        );
        let width = text_area.width as usize;

        let mut text = vec![
            Line::styled(
                truncate_str(&track.title, width),
                Style::default()
                    .fg(AMBER_BRIGHT)
                    .add_modifier(Modifier::BOLD),
            ),
            Line::styled(
                truncate_str(&track.artist, width),
                Style::default().fg(AMBER_MAIN),
            ),
        ];
        if let Some(album) = &track.album {
            text.push(Line::styled(truncate_str(album, width), dim));
        }
        text.push(Line::default());

        let visible = (text_area.height as usize).saturating_sub(text.len());
        match &view.lyrics {
            Loadable::Loading => text.push(Line::styled("Loading lyrics...", dim)),
            Loadable::Missing(reason) => text.push(Line::styled(*reason, dim)),
            Loadable::Ready(lyrics) => {
                let mut lines: Vec<Line> = wrap_text(&lyrics.body, width)
                    .into_iter()
                    .map(|l| Line::styled(l, Style::default().fg(AMBER_MAIN)))
                    .collect();
                lines.push(Line::default());
                let source = wrap_text(&lyrics.source, width);
                lines.extend(source.into_iter().map(|l| Line::styled(l, dim)));

                let total = lines.len();
                view.scroll = view.scroll.min(total.saturating_sub(visible));
                if visible > 0 && total > visible {
                    let last = view.scroll + visible;
                    let position = format!(" [ ↑/↓ {}-{last} / {total} ] ", view.scroll + 1);
                    block = block.title_bottom(Line::styled(position, dim).right_aligned());
                }
                text.extend(lines.into_iter().skip(view.scroll).take(visible));
            }
        }

        frame.render_widget(block, area);
        frame.render_widget(Paragraph::new(text), text_area);
        if cover_width > 0 {
            let cover = match &mut view.cover {
                Loadable::Ready(cover) => {
                    let color = self.settings.cover_in_color;
                    cover_lines(cover, cover_width, cover_area.height, color)
                }
                Loadable::Loading => vec![Line::styled("Loading cover...", dim)],
                Loadable::Missing(reason) => vec![Line::styled(*reason, dim)],
            };
            frame.render_widget(Paragraph::new(cover), cover_area);
        }
    }
}

/// Dibuja la portada con medios bloques: cada carácter muestra dos píxeles, uno sobre otro.
fn cover_lines(cover: &mut Cover, cols: u16, rows: u16, in_color: bool) -> Vec<Line<'static>> {
    let (width, height) = fit_size(cover.original.dimensions(), cols.into(), rows.into());
    if cover.scaled.dimensions() != (width, height) {
        cover.scaled = imageops::resize(&cover.original, width, height, FilterType::Triangle);
    }
    let color = |x, y| {
        let pixel = *cover.scaled.get_pixel(x, y);
        if in_color {
            let Rgb([r, g, b]) = pixel;
            Color::Rgb(r, g, b)
        } else {
            amber_tone(pixel)
        }
    };
    let left = " ".repeat((u32::from(cols) - width) as usize / 2);
    (0..height / 2)
        .map(|row| {
            let cells = (0..width).map(|x| {
                let style = Style::default()
                    .fg(color(x, row * 2))
                    .bg(color(x, row * 2 + 1));
                Span::styled("▀", style)
            });
            std::iter::once(Span::raw(left.clone())).chain(cells).collect()
        })
        .collect()
}

/// Mayor tamaño en píxeles que entra en `cols` × `rows` sin deformar. El alto siempre es par.
fn fit_size((width, height): (u32, u32), cols: u32, rows: u32) -> (u32, u32) {
    let (width, height) = (f64::from(width.max(1)), f64::from(height.max(1)));
    let scale = (f64::from(cols) / width).min(f64::from(rows * 2) / height);
    let fitted_width = (width * scale).round() as u32;
    let fitted_rows = (height * scale / 2.0).round() as u32;
    (
        fitted_width.clamp(1, cols.max(1)),
        fitted_rows.clamp(1, rows.max(1)) * 2,
    )
}

fn amber_tone(Rgb([r, g, b]): Rgb<u8>) -> Color {
    let light = (0.299 * f32::from(r) + 0.587 * f32::from(g) + 0.114 * f32::from(b)) / 255.0;
    let (from, to, t) = if light < 0.5 {
        (AMBER_RAMP[0], AMBER_RAMP[1], light * 2.0)
    } else {
        (AMBER_RAMP[1], AMBER_RAMP[2], light * 2.0 - 1.0)
    };
    let mix = |i: usize| (from[i] + (to[i] - from[i]) * t).round() as u8;
    Color::Rgb(mix(0), mix(1), mix(2))
}

/// Parte el texto en renglones de hasta `width` columnas, cortando entre palabras si es posible.
fn wrap_text(text: &str, width: usize) -> Vec<String> {
    let width = width.max(2);
    let mut lines = Vec::new();
    for source in text.lines() {
        let mut line = String::new();
        for word in source.split_whitespace() {
            if !line.is_empty() {
                if line.width() + 1 + word.width() <= width {
                    line.push(' ');
                } else {
                    lines.push(std::mem::take(&mut line));
                }
            }
            // Idiomas sin espacios o palabras más largas que el renglón
            for ch in word.chars() {
                if line.width() + ch.width().unwrap_or(0) > width {
                    lines.push(std::mem::take(&mut line));
                }
                line.push(ch);
            }
        }
        lines.push(line);
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lyrics_wrap_between_words_and_keep_verse_breaks() {
        assert_eq!(
            wrap_text("one two three\n\nfour", 8),
            ["one two", "three", "", "four"]
        );
        assert_eq!(wrap_text("abcdefghij", 4), ["abcd", "efgh", "ij"]);
        for line in wrap_text("さくら さくら 野山も里も", 7) {
            assert!(line.width() <= 7 && !line.is_empty());
        }
    }

    #[test]
    fn covers_fit_without_distortion() {
        assert_eq!(fit_size((256, 256), 38, 19), (38, 38));
        assert_eq!(fit_size((256, 256), 30, 19), (30, 30));
        assert_eq!(fit_size((640, 360), 32, 19), (32, 18));
        assert_eq!(fit_size((1, 5000), 10, 5), (1, 10));
    }

    #[test]
    fn covers_are_amber_unless_color_is_on() {
        let mut cover = Cover {
            original: RgbImage::from_pixel(8, 8, Rgb([0, 0, 255])),
            scaled: RgbImage::new(0, 0),
        };
        let color = cover_lines(&mut cover, 4, 2, true);
        assert_eq!(color.len(), 2);
        assert_eq!(color[0].spans[1].style.fg, Some(Color::Rgb(0, 0, 255)));

        let amber = cover_lines(&mut cover, 4, 2, false);
        let Some(Color::Rgb(r, g, b)) = amber[0].spans[1].style.fg else {
            panic!("sin color");
        };
        assert!(r > g && g > b);
    }
}
