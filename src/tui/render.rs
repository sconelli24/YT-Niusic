use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, List, ListItem, Paragraph, Wrap};
use unicode_width::UnicodeWidthStr;

use super::artist::{ArtistRow, artist_rows};
use super::rows::{Row, join_label, list_items};
use super::{FocusPane, InputMode, LibrarySection, Screen, Tab, TuiApp};
use crate::audio::PlaybackStatus;
use crate::security::ENCRYPTED_SESSION_FILE;
use crate::updater::CURRENT_VERSION;
use crate::ytm::{AlbumSummary, LikeStatus, Track};

// === Paleta Amber Monochrome Console (24-bit RGB) ===
const BG_OBSIDIAN: Color = Color::Rgb(17, 13, 8);
pub(super) const BG_PANEL: Color = Color::Rgb(22, 16, 10);
pub(super) const AMBER_BRIGHT: Color = Color::Rgb(255, 212, 120);
pub(super) const AMBER_MAIN: Color = Color::Rgb(255, 176, 46);
pub(super) const AMBER_DIM: Color = Color::Rgb(176, 124, 48);
const BRONZE: Color = Color::Rgb(110, 75, 26);
const AMBER_ALERT: Color = Color::Rgb(255, 96, 56);

impl TuiApp {
    pub(super) fn draw(&mut self, frame: &mut Frame) {
        let area = frame.area();
        frame.render_widget(
            Block::default().style(Style::default().bg(BG_OBSIDIAN).fg(AMBER_MAIN)),
            area,
        );

        if self.screen == Screen::Login {
            self.draw_login_screen(frame, area);
            return;
        }

        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(4), // Top console bar
                Constraint::Min(8),    // Main catalog + radio queue
                Constraint::Length(4), // Bottom audio deck bar
                Constraint::Length(1), // Contextual shortcuts
            ])
            .split(area);

        self.draw_header(frame, chunks[0]);

        if self.player_view {
            self.draw_now_playing(frame, chunks[1]);
        } else {
            let body = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([Constraint::Percentage(62), Constraint::Percentage(38)])
                .split(chunks[1]);

            self.draw_catalog(frame, body[0]);
            self.draw_queue(frame, body[1]);
        }
        self.draw_player(frame, chunks[2]);
        self.draw_help_line(frame, chunks[3]);
        if self.input_mode == InputMode::Help {
            self.draw_help_popup(frame, area);
        }
    }

    fn draw_login_screen(&self, frame: &mut Frame, area: Rect) {
        let card_w = area.width.saturating_sub(4).min(84);
        let card_h = area.height.saturating_sub(2).min(28);
        let x = area.x + area.width.saturating_sub(card_w) / 2;
        let y = area.y + area.height.saturating_sub(card_h) / 2;
        let card_area = Rect::new(x, y, card_w, card_h);

        let browser_hint = self
            .detected_browser_name
            .as_deref()
            .unwrap_or("No Chromium browser detected");
        let vault = self.paths.data_dir.join(ENCRYPTED_SESSION_FILE);

        let mut lines = vec![
            Line::from(Span::styled(
                format!("  YT-NIUSIC v{CURRENT_VERSION} // YOUTUBE MUSIC CONSOLE"),
                Style::default()
                    .fg(AMBER_BRIGHT)
                    .add_modifier(Modifier::BOLD),
            )),
            Line::from(Span::styled(
                "  ────────────────────────────────────────────────────────────────────",
                Style::default().fg(BRONZE),
            )),
            Line::from(Span::styled(
                "  Inicia sesión con Google para acceder a Biblioteca, Historial, Me gusta",
                Style::default().fg(AMBER_MAIN),
            )),
            Line::from(Span::styled(
                "  y Radio personalizada. Queda cifrada con Windows DPAPI en este equipo.",
                Style::default().fg(AMBER_DIM),
            )),
            Line::from(""),
            Line::from(vec![
                Span::styled(
                    "  [Enter / g] ",
                    Style::default()
                        .bg(AMBER_MAIN)
                        .fg(BG_OBSIDIAN)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!(" Iniciar sesión con Google ({browser_hint})  [RECOMENDADO]"),
                    Style::default()
                        .fg(AMBER_BRIGHT)
                        .add_modifier(Modifier::BOLD),
                ),
            ]),
        ];

        if let Some(fb) = &self.auth_feedback {
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                format!("  > {fb}"),
                Style::default()
                    .fg(if fb.starts_with("ERR") {
                        AMBER_ALERT
                    } else {
                        AMBER_BRIGHT
                    })
                    .add_modifier(Modifier::BOLD),
            )));
        }

        if let Some(upd) = &self.available_update {
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                format!(
                    "  [u] NUEVA VERSIÓN DISPONIBLE: v{} (actual v{}) — Presiona [u] para actualizar",
                    upd.version, CURRENT_VERSION
                ),
                Style::default()
                    .bg(AMBER_MAIN)
                    .fg(BG_OBSIDIAN)
                    .add_modifier(Modifier::BOLD),
            )));
        }

        lines.extend([
            Line::from(""),
            Line::from(Span::styled(
                "  [o]  Vincular con código Google TV (abre google.com/device)",
                Style::default().fg(AMBER_MAIN),
            )),
            Line::from(Span::styled(
                "  [i]  Avanzado: Importar archivo cookies.txt",
                Style::default().fg(AMBER_DIM),
            )),
            Line::from(Span::styled(
                "  [c]  Avanzado: Pegar cabecera Cookie (enmascarado)",
                Style::default().fg(AMBER_DIM),
            )),
            Line::from(Span::styled(
                if self.login_cancel.is_some() {
                    "  [Esc] Cancelar inicio de sesión en navegador   [q] Salir"
                } else {
                    "  [s / Esc] Continuar sin cuenta (Modo Invitado) [q] Salir"
                },
                Style::default().fg(AMBER_DIM),
            )),
        ]);

        if self.input_mode == InputMode::PasteCookie {
            let masked = "*".repeat(self.cookie_input.len().min(42));
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                format!("  COOKIE (Enter=Guardar, Esc=Cancelar) > {masked}_"),
                Style::default()
                    .bg(AMBER_MAIN)
                    .fg(BG_OBSIDIAN)
                    .add_modifier(Modifier::BOLD),
            )));
        }

        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            format!("  DPAPI VAULT: {}", vault.display()),
            Style::default().fg(BRONZE),
        )));

        let block = Block::default()
            .title(Span::styled(
                " [ INICIO DE SESIÓN // GOOGLE + WINDOWS DPAPI ] ",
                Style::default()
                    .fg(AMBER_BRIGHT)
                    .add_modifier(Modifier::BOLD),
            ))
            .borders(Borders::ALL)
            .border_style(Style::default().fg(AMBER_MAIN))
            .style(Style::default().bg(BG_PANEL));

        let p = Paragraph::new(lines)
            .block(block)
            .wrap(Wrap { trim: false });
        frame.render_widget(p, card_area);
    }

    fn draw_header(&self, frame: &mut Frame, area: Rect) {
        let auth_tag = if self.session_expired {
            "[4:AUTH:EXP]"
        } else if self.auth_status.has_cookie {
            "[4:AUTH:ON]"
        } else if self.auth_status.has_oauth {
            "[4:AUTH:TV]"
        } else {
            "[4:AUTH:OFF]"
        };

        let tab_span = |label: &'static str, active: bool| -> Span<'static> {
            if active {
                Span::styled(
                    format!(" {label} "),
                    Style::default()
                        .bg(AMBER_MAIN)
                        .fg(BG_OBSIDIAN)
                        .add_modifier(Modifier::BOLD),
                )
            } else {
                Span::styled(format!(" {label} "), Style::default().fg(AMBER_DIM))
            }
        };

        let cursor = if self.input_mode == InputMode::Search {
            "_"
        } else {
            ""
        };
        let search_style = if self.input_mode == InputMode::Search {
            Style::default()
                .fg(AMBER_BRIGHT)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(AMBER_MAIN)
        };

        let line1 = Line::from(vec![
            Span::styled(
                format!(" YT-NIUSIC v{CURRENT_VERSION} // AUDIO CONSOLE "),
                Style::default()
                    .fg(AMBER_BRIGHT)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(" │ ", Style::default().fg(BRONZE)),
            Span::styled(
                &self.status_line,
                Style::default().fg(if self.available_update.is_some() {
                    AMBER_BRIGHT
                } else {
                    AMBER_DIM
                }),
            ),
        ]);

        let line2 = Line::from(vec![
            Span::styled(" FIND > ", Style::default().fg(AMBER_BRIGHT)),
            Span::styled(format!("{}{cursor}", self.search_input), search_style),
            Span::styled("   ", Style::default()),
            tab_span("[1:SONGS]", self.tab == Tab::Songs),
            tab_span("[2:ALBUMS]", self.tab == Tab::Albums),
            tab_span("[3:LIBRARY]", self.tab == Tab::Library),
            tab_span(auth_tag, self.tab == Tab::Auth),
            tab_span("[5:ARTISTS]", self.tab == Tab::Artists),
        ]);

        let block = Block::default()
            .borders(Borders::ALL)
            .border_style(
                Style::default().fg(if self.input_mode == InputMode::Search {
                    AMBER_MAIN
                } else {
                    BRONZE
                }),
            )
            .style(Style::default().bg(BG_PANEL));

        let p = Paragraph::new(vec![line1, line2]).block(block);
        frame.render_widget(p, area);
    }

    fn draw_catalog(&mut self, frame: &mut Frame, area: Rect) {
        let title = if self.loading_album {
            " [ CATALOG // LOADING... ] "
        } else if self.selected_album.is_some() {
            " [ CATALOG // TRACKS (ESC: BACK) ] "
        } else {
            match self.tab {
                Tab::Songs => " [ CATALOG // SONGS ] ",
                Tab::Albums => " [ CATALOG // ALBUMS ] ",
                Tab::Library => match self.library_section {
                    LibrarySection::History => " [ LIBRARY // HISTORY (h/l/b/m) ] ",
                    LibrarySection::Liked => " [ LIBRARY // LIKED (h/l/b/m) ] ",
                    LibrarySection::SavedAlbums => " [ LIBRARY // ALBUMS (h/l/b/m) ] ",
                    LibrarySection::Playlists => " [ LIBRARY // PLAYLISTS (h/l/b/m) ] ",
                },
                Tab::Auth => " [ SYSTEM // ACCOUNT & DPAPI ] ",
                Tab::Artists if self.selected_artist.is_some() => {
                    " [ CATALOG // ARTIST (ESC: BACK) ] "
                }
                Tab::Artists => " [ CATALOG // ARTISTS ] ",
            }
        };

        let border_color = if self.focus == FocusPane::Catalog {
            AMBER_MAIN
        } else {
            BRONZE
        };

        let block = Block::default()
            .title(Span::styled(
                title,
                Style::default()
                    .fg(AMBER_BRIGHT)
                    .add_modifier(Modifier::BOLD),
            ))
            .borders(Borders::ALL)
            .border_style(Style::default().fg(border_color))
            .style(Style::default().bg(BG_PANEL));

        if self.tab == Tab::Auth && self.selected_album.is_none() {
            self.draw_auth_panel(frame, area, block);
            return;
        }

        let width = area.width.saturating_sub(4) as usize;
        let hint = |text: &str| {
            vec![ListItem::new(Line::from(Span::styled(
                format!(" > {text}"),
                Style::default().fg(AMBER_DIM),
            )))]
        };

        let items: Vec<ListItem> = if let Some(alb) = &self.selected_album {
            self.track_items(&alb.tracks, width)
        } else if let Some(artist) = self.visible_artist() {
            let rows: Vec<Row> = artist_rows(artist)
                .into_iter()
                .map(|row| match row {
                    ArtistRow::Track(i, t) => self.track_row(i, t),
                    ArtistRow::AllSongs(_) => Row {
                        main: "ALL SONGS",
                        ..Row::default()
                    },
                    ArtistRow::Album(i, a) => album_row(i, a, &a.album_type),
                })
                .collect();
            list_items(&rows, width)
        } else {
            match self.tab {
                Tab::Songs if self.songs.is_empty() => {
                    hint("Press '/' to search songs, albums or artists, Enter to play.")
                }
                Tab::Songs => self.track_items(&self.songs, width),
                Tab::Albums if self.albums.is_empty() => hint("Search above to browse albums."),
                Tab::Albums => album_items(&self.albums, width),
                Tab::Library if !self.auth_status.has_cookie => {
                    hint("Press '4' to link your Google account (DPAPI encrypted).")
                }
                Tab::Library if self.loading_library => {
                    hint("Loading your YouTube Music library...")
                }
                Tab::Library => match self.library_section {
                    LibrarySection::SavedAlbums => album_items(&self.library_albums, width),
                    LibrarySection::Playlists => {
                        let rows: Vec<Row> = self
                            .library_playlists
                            .iter()
                            .enumerate()
                            .map(|(i, p)| Row {
                                index: Some(i + 1),
                                main: &p.title,
                                detail: &p.owner,
                                right: p
                                    .track_count
                                    .map(|n| format!("{n} tracks"))
                                    .unwrap_or_default(),
                                ..Row::default()
                            })
                            .collect();
                        list_items(&rows, width)
                    }
                    LibrarySection::History | LibrarySection::Liked => {
                        self.track_items(&self.library_tracks, width)
                    }
                },
                Tab::Auth => Vec::new(),
                Tab::Artists if self.artists.is_empty() => hint("Press '/' to search artists."),
                Tab::Artists => {
                    let rows: Vec<Row> = self
                        .artists
                        .iter()
                        .enumerate()
                        .map(|(i, a)| Row {
                            index: Some(i + 1),
                            main: &a.name,
                            ..Row::default()
                        })
                        .collect();
                    list_items(&rows, width)
                }
            }
        };

        let list = List::new(items).block(block).highlight_style(
            Style::default()
                .bg(AMBER_MAIN)
                .fg(BG_OBSIDIAN)
                .add_modifier(Modifier::BOLD),
        );

        frame.render_stateful_widget(list, area, &mut self.catalog_state);
    }

    fn track_row<'a>(&self, index: usize, track: &'a Track) -> Row<'a> {
        let playing = self
            .player
            .queue()
            .current()
            .is_some_and(|t| t.id == track.id);
        let rating = self.track_ratings.get(&track.id).copied();
        Row::track(index, track, playing, rating)
    }

    fn track_items(&self, tracks: &[Track], width: usize) -> Vec<ListItem<'static>> {
        let rows: Vec<Row> = tracks
            .iter()
            .enumerate()
            .map(|(i, t)| self.track_row(i + 1, t))
            .collect();
        list_items(&rows, width)
    }

    fn draw_auth_panel(&self, frame: &mut Frame, area: Rect, block: Block<'_>) {
        let vault = self.paths.data_dir.join(ENCRYPTED_SESSION_FILE);
        let browser_hint = self
            .detected_browser_name
            .as_deref()
            .unwrap_or("Not detected");
        let cookie_state = if self.session_expired {
            "EXPIRED (PRESS [g] TO RE-LOGIN)"
        } else if self.auth_status.has_cookie {
            "ACTIVE (PERSISTENT)"
        } else {
            "NONE"
        };

        let mut lines = vec![
            Line::from(Span::styled(
                format!(" VAULT: {} (WINDOWS DPAPI)", vault.display()),
                Style::default().fg(AMBER_BRIGHT),
            )),
            Line::from(Span::styled(
                format!(
                    " STATUS: GOOGLE_SESSION={}  //  OAUTH_TV={}",
                    cookie_state,
                    if self.auth_status.has_oauth {
                        "ACTIVE"
                    } else {
                        "NONE"
                    }
                ),
                Style::default().fg(if self.session_expired {
                    AMBER_ALERT
                } else {
                    AMBER_MAIN
                }),
            )),
            Line::from(""),
            Line::from(Span::styled(
                " COMMANDS:",
                Style::default().fg(AMBER_BRIGHT),
            )),
            Line::from(Span::styled(
                format!("   [g] Sign in with Google ({browser_hint}) -> Auto-save in DPAPI"),
                Style::default()
                    .fg(AMBER_BRIGHT)
                    .add_modifier(Modifier::BOLD),
            )),
            Line::from(Span::styled(
                "   [o] Link Google TV OAuth device code (opens google.com/device)",
                Style::default().fg(AMBER_MAIN),
            )),
            Line::from(Span::styled(
                "   [i] Import cookies.txt via Windows file dialog",
                Style::default().fg(AMBER_DIM),
            )),
            Line::from(Span::styled(
                "   [c] Paste Cookie header directly (masked + zeroized)",
                Style::default().fg(AMBER_DIM),
            )),
            Line::from(Span::styled(
                format!(
                    "   [t] Auto-wipe cookies.txt after import: [{}]",
                    if self.delete_cookie_file { "ON" } else { "OFF" }
                ),
                Style::default().fg(AMBER_DIM),
            )),
            Line::from(Span::styled(
                "   [x] Logout & clear stored session (cookies + OAuth)",
                Style::default().fg(AMBER_ALERT),
            )),
        ];

        if self.login_cancel.is_some() {
            lines.push(Line::from(Span::styled(
                "   [Esc] Cancel active browser sign-in",
                Style::default().fg(AMBER_ALERT),
            )));
        }

        if self.input_mode == InputMode::PasteCookie {
            let masked = "*".repeat(self.cookie_input.len().min(48));
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                format!(" PASTE COOKIE (Enter=Save, Esc=Cancel) > {masked}_"),
                Style::default()
                    .bg(AMBER_MAIN)
                    .fg(BG_OBSIDIAN)
                    .add_modifier(Modifier::BOLD),
            )));
        }

        if let Some(upd) = &self.available_update {
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                format!(
                    "  [u] NUEVA VERSIÓN DISPONIBLE: v{} (actual v{}) — Presiona [u] para actualizar",
                    upd.version, CURRENT_VERSION
                ),
                Style::default()
                    .bg(AMBER_MAIN)
                    .fg(BG_OBSIDIAN)
                    .add_modifier(Modifier::BOLD),
            )));
        }

        if let Some(fb) = &self.auth_feedback {
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                format!(" > {fb}"),
                Style::default().fg(AMBER_BRIGHT),
            )));
        }

        let p = Paragraph::new(lines)
            .block(block)
            .wrap(Wrap { trim: false });
        frame.render_widget(p, area);
    }

    fn draw_queue(&mut self, frame: &mut Frame, area: Rect) {
        let queue = self.player.queue();
        let auto_tag = if queue.autoplay_enabled {
            "AUTOPLAY: ON"
        } else {
            "AUTOPLAY: OFF"
        };
        let border_color = if self.focus == FocusPane::Queue {
            AMBER_MAIN
        } else {
            BRONZE
        };

        let title = format!(" [ UP NEXT // {auto_tag} ] ");
        let block = Block::default()
            .title(Span::styled(
                title,
                Style::default()
                    .fg(AMBER_BRIGHT)
                    .add_modifier(Modifier::BOLD),
            ))
            .borders(Borders::ALL)
            .border_style(Style::default().fg(border_color))
            .style(Style::default().bg(BG_PANEL));

        let inner_width = area.width.saturating_sub(4) as usize;
        let items: Vec<ListItem> = if queue.upcoming().is_empty() {
            let msg = if queue.is_radio_loading() {
                " > Syncing Google Radio..."
            } else {
                " > Play any track for Google Radio."
            };
            vec![ListItem::new(Line::from(Span::styled(
                msg,
                Style::default().fg(AMBER_DIM),
            )))]
        } else {
            let rows: Vec<Row> = queue
                .upcoming()
                .iter()
                .enumerate()
                .map(|(i, t)| Row::track(i + 1, t, false, self.track_ratings.get(&t.id).copied()))
                .collect();
            list_items(&rows, inner_width)
        };

        let list = List::new(items).block(block).highlight_style(
            Style::default()
                .bg(AMBER_MAIN)
                .fg(BG_OBSIDIAN)
                .add_modifier(Modifier::BOLD),
        );

        frame.render_stateful_widget(list, area, &mut self.queue_state);
    }

    fn draw_player(&self, frame: &mut Frame, area: Rect) {
        let block = Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(BRONZE))
            .style(Style::default().bg(BG_PANEL));

        let state_label = match self.player.status() {
            PlaybackStatus::Playing => "PLAYING",
            PlaybackStatus::Paused => "PAUSED",
            PlaybackStatus::Buffering => "BUFFERING",
            PlaybackStatus::Error(_) => "ERROR",
            PlaybackStatus::Idle => "IDLE",
        };

        let width = area.width.saturating_sub(2) as usize;
        let track_line = if let Some(t) = self.player.queue().current() {
            let quality = self
                .player
                .codec_label()
                .map(|codec| format!(" [{codec}] "))
                .unwrap_or_default();
            let mut spans = vec![Span::styled(
                format!(" {state_label} "),
                Style::default()
                    .fg(AMBER_BRIGHT)
                    .add_modifier(Modifier::BOLD),
            )];
            if self.auth_status.has_cookie {
                match self.track_ratings.get(&t.id).copied() {
                    Some(LikeStatus::Like) => spans.push(Span::styled(
                        "[♥ LIKED] ",
                        Style::default()
                            .fg(AMBER_BRIGHT)
                            .add_modifier(Modifier::BOLD),
                    )),
                    Some(LikeStatus::Dislike) => spans.push(Span::styled(
                        "[✕ DISLIKED] ",
                        Style::default()
                            .fg(AMBER_ALERT)
                            .add_modifier(Modifier::BOLD),
                    )),
                    Some(LikeStatus::Indifferent) => {
                        spans.push(Span::styled("[♡] ", Style::default().fg(BRONZE)));
                    }
                    None if self.rating_loading_for.as_deref() == Some(t.id.as_str()) => {
                        spans.push(Span::styled("[…] ", Style::default().fg(BRONZE)));
                    }
                    None => {}
                }
            }
            let used: usize = spans.iter().map(Span::width).sum();
            let label_width = width.saturating_sub(used + quality.width());
            let (title, artist) = join_label(&t.title, &t.artist, label_width);
            spans.push(Span::styled(
                title,
                Style::default()
                    .fg(AMBER_BRIGHT)
                    .add_modifier(Modifier::BOLD),
            ));
            spans.push(Span::styled(artist, Style::default().fg(AMBER_MAIN)));
            spans.push(Span::styled(quality, Style::default().fg(AMBER_DIM)));
            Line::from(spans)
        } else {
            Line::from(Span::styled(
                " IDLE // NO TRACK LOADED",
                Style::default().fg(AMBER_DIM),
            ))
        };

        let total_s = self.player.duration().map(|d| d.as_secs()).unwrap_or(0);
        let cur_s = self.player.position().as_secs();
        let ratio = if total_s > 0 {
            (cur_s as f64 / total_s as f64).clamp(0.0, 1.0)
        } else {
            0.0
        };

        let elapsed = format!(" {} ", format_secs(cur_s as u32));
        let total = if total_s > 0 {
            format!(" {}   ", format_secs(total_s as u32))
        } else {
            " --:--   ".to_string()
        };
        let vol_blocks = 8usize;
        let vol_filled = ((vol_blocks as f32) * self.settings.volume).round() as usize;
        let volume = format!(
            "[{}{}] {:>3}% ",
            "■".repeat(vol_filled.min(vol_blocks)),
            "─".repeat(vol_blocks.saturating_sub(vol_filled)),
            (self.settings.volume * 100.0).round() as u32
        );

        // La barra ocupa todo lo que dejan libre los tiempos y el volumen
        let around = elapsed.width() + total.width() + "VOL ".len() + volume.width();
        let bar_w = width.saturating_sub(around);
        let filled = ((bar_w as f64) * ratio).round() as usize;

        let bar_line = Line::from(vec![
            Span::styled(elapsed, Style::default().fg(AMBER_BRIGHT)),
            Span::styled("━".repeat(filled), Style::default().fg(AMBER_MAIN)),
            Span::styled("─".repeat(bar_w - filled), Style::default().fg(BRONZE)),
            Span::styled(total, Style::default().fg(AMBER_DIM)),
            Span::styled("VOL ", Style::default().fg(AMBER_DIM)),
            Span::styled(volume, Style::default().fg(AMBER_MAIN)),
        ]);

        let p = Paragraph::new(vec![track_line, bar_line]).block(block);
        frame.render_widget(p, area);
    }
}

fn album_row<'a>(index: usize, album: &'a AlbumSummary, detail: &'a str) -> Row<'a> {
    Row {
        index: Some(index),
        main: &album.title,
        detail,
        right: album.year.map(|y| y.to_string()).unwrap_or_default(),
        ..Row::default()
    }
}

fn album_items(albums: &[AlbumSummary], width: usize) -> Vec<ListItem<'static>> {
    let rows: Vec<Row> = albums
        .iter()
        .enumerate()
        .map(|(i, a)| album_row(i + 1, a, &a.artist))
        .collect();
    list_items(&rows, width)
}

pub(super) fn format_secs(total: u32) -> String {
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}
