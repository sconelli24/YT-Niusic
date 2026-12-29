use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, List, ListItem, Paragraph, Wrap};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use super::artist::{ArtistRow, artist_rows};
use super::{FocusPane, InputMode, LibrarySection, Screen, Tab, TuiApp};
use crate::audio::PlaybackStatus;
use crate::security::ENCRYPTED_SESSION_FILE;
use crate::updater::CURRENT_VERSION;
use crate::ytm::{AlbumSummary, LikeStatus, PlaylistSummary, Track};

// === Paleta Amber Monochrome Console (24-bit RGB) ===
const BG_OBSIDIAN: Color = Color::Rgb(17, 13, 8);
const BG_PANEL: Color = Color::Rgb(22, 16, 10);
const AMBER_BRIGHT: Color = Color::Rgb(255, 212, 120);
const AMBER_MAIN: Color = Color::Rgb(255, 176, 46);
const AMBER_DIM: Color = Color::Rgb(176, 124, 48);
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
                Constraint::Length(5), // Bottom audio deck bar
            ])
            .split(area);

        self.draw_header(frame, chunks[0]);

        let body = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(62), Constraint::Percentage(38)])
            .split(chunks[1]);

        self.draw_catalog(frame, body[0]);
        self.draw_queue(frame, body[1]);
        self.draw_player(frame, chunks[2]);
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

        let current_id = self.player.queue().current().map(|t| t.id.as_str());
        let inner_width = area.width.saturating_sub(4) as usize;

        let items: Vec<ListItem> = if let Some(alb) = &self.selected_album {
            alb.tracks
                .iter()
                .enumerate()
                .map(|(i, t)| {
                    format_track_item(
                        i + 1,
                        t,
                        current_id == Some(t.id.as_str()),
                        self.track_ratings.get(&t.id).copied(),
                        inner_width,
                    )
                })
                .collect()
        } else {
            match self.tab {
                Tab::Songs => {
                    if self.songs.is_empty() {
                        vec![ListItem::new(Line::from(Span::styled(
                            " > Press '/' to search songs, albums or artists, Enter to play.",
                            Style::default().fg(AMBER_DIM),
                        )))]
                    } else {
                        self.songs
                            .iter()
                            .enumerate()
                            .map(|(i, t)| {
                                format_track_item(
                                    i + 1,
                                    t,
                                    current_id == Some(t.id.as_str()),
                                    self.track_ratings.get(&t.id).copied(),
                                    inner_width,
                                )
                            })
                            .collect()
                    }
                }
                Tab::Albums => {
                    if self.albums.is_empty() {
                        vec![ListItem::new(Line::from(Span::styled(
                            " > Search above to browse albums.",
                            Style::default().fg(AMBER_DIM),
                        )))]
                    } else {
                        self.albums
                            .iter()
                            .enumerate()
                            .map(|(i, a)| format_album_item(i + 1, a, inner_width))
                            .collect()
                    }
                }
                Tab::Library => {
                    if !self.auth_status.has_cookie {
                        vec![ListItem::new(Line::from(Span::styled(
                            " > Press '4' to link your Google account (DPAPI encrypted).",
                            Style::default().fg(AMBER_DIM),
                        )))]
                    } else if self.loading_library {
                        vec![ListItem::new(Line::from(Span::styled(
                            " > Loading your YouTube Music library...",
                            Style::default().fg(AMBER_DIM),
                        )))]
                    } else if self.library_section == LibrarySection::SavedAlbums {
                        self.library_albums
                            .iter()
                            .enumerate()
                            .map(|(i, a)| format_album_item(i + 1, a, inner_width))
                            .collect()
                    } else if self.library_section == LibrarySection::Playlists {
                        self.library_playlists
                            .iter()
                            .enumerate()
                            .map(|(i, p)| format_playlist_item(i + 1, p, inner_width))
                            .collect()
                    } else {
                        self.library_tracks
                            .iter()
                            .enumerate()
                            .map(|(i, t)| {
                                format_track_item(
                                    i + 1,
                                    t,
                                    current_id == Some(t.id.as_str()),
                                    self.track_ratings.get(&t.id).copied(),
                                    inner_width,
                                )
                            })
                            .collect()
                    }
                }
                Tab::Auth => Vec::new(),
                Tab::Artists => {
                    if let Some(artist) = self.visible_artist() {
                        artist_rows(artist)
                            .into_iter()
                            .map(|row| match row {
                                ArtistRow::Track(i, t) => format_track_item(
                                    i,
                                    t,
                                    current_id == Some(t.id.as_str()),
                                    self.track_ratings.get(&t.id).copied(),
                                    inner_width,
                                ),
                                ArtistRow::AllSongs(_) => text_item(
                                    "   » ALL SONGS",
                                    inner_width,
                                    Style::default()
                                        .fg(AMBER_BRIGHT)
                                        .add_modifier(Modifier::BOLD),
                                ),
                                ArtistRow::Album(i, a) => {
                                    let year =
                                        a.year.map(|y| format!("{y}, ")).unwrap_or_default();
                                    text_item(
                                        &format!("  {i:02} {} ({year}{})", a.title, a.album_type),
                                        inner_width,
                                        Style::default().fg(AMBER_MAIN),
                                    )
                                }
                            })
                            .collect()
                    } else if self.artists.is_empty() {
                        vec![text_item(
                            " > Press '/' to search artists.",
                            inner_width,
                            Style::default().fg(AMBER_DIM),
                        )]
                    } else {
                        self.artists
                            .iter()
                            .enumerate()
                            .map(|(i, a)| {
                                text_item(
                                    &format!("  {:02} {}", i + 1, a.name),
                                    inner_width,
                                    Style::default().fg(AMBER_MAIN),
                                )
                            })
                            .collect()
                    }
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
            queue
                .upcoming()
                .iter()
                .enumerate()
                .map(|(i, t)| {
                    format_track_item(
                        i + 1,
                        t,
                        false,
                        self.track_ratings.get(&t.id).copied(),
                        inner_width,
                    )
                })
                .collect()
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

        let track_line = if let Some(t) = self.player.queue().current() {
            let codec = self.player.codec_label().unwrap_or("AAC");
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
            spans.push(Span::styled(
                format!("{} ", t.title),
                Style::default()
                    .fg(AMBER_BRIGHT)
                    .add_modifier(Modifier::BOLD),
            ));
            spans.push(Span::styled(
                format!("— {}  ", t.artist),
                Style::default().fg(AMBER_MAIN),
            ));
            spans.push(Span::styled(
                format!("[{codec}]"),
                Style::default().fg(AMBER_DIM),
            ));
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

        let bar_w = (area.width as usize).saturating_sub(54).clamp(12, 40);
        let filled = ((bar_w as f64) * ratio).round() as usize;
        let prog_bar = format!(
            "[{}{}]",
            "■".repeat(filled.min(bar_w)),
            "─".repeat(bar_w.saturating_sub(filled))
        );

        let vol_blocks = 8usize;
        let vol_filled = ((vol_blocks as f32) * self.settings.volume).round() as usize;
        let vol_bar = format!(
            "[{}{}] {:>3}%",
            "■".repeat(vol_filled.min(vol_blocks)),
            "─".repeat(vol_blocks.saturating_sub(vol_filled)),
            (self.settings.volume * 100.0).round() as u32
        );

        let bar_line = Line::from(vec![
            Span::styled(
                format!(" {} ", format_secs(cur_s as u32)),
                Style::default().fg(AMBER_BRIGHT),
            ),
            Span::styled(prog_bar, Style::default().fg(AMBER_MAIN)),
            Span::styled(
                format!(
                    " {}   ",
                    if total_s > 0 {
                        format_secs(total_s as u32)
                    } else {
                        "--:--".to_string()
                    }
                ),
                Style::default().fg(AMBER_DIM),
            ),
            Span::styled("VOL ", Style::default().fg(AMBER_DIM)),
            Span::styled(vol_bar, Style::default().fg(AMBER_MAIN)),
        ]);

        let help_line = Line::from(Span::styled(
            " [/]Find [1-5]Tabs [Tab]Pane [Enter]Play [Space]Pause [n/p]Next/Prev [←/→]Seek [+/-]Vol [f/L]Like [D]Dislike [a]Autoplay [e]Queue [q]Quit",
            Style::default().fg(BRONZE),
        ));

        let p = Paragraph::new(vec![track_line, bar_line, help_line]).block(block);
        frame.render_widget(p, area);
    }
}

fn format_track_line(
    index: usize,
    track: &Track,
    is_playing: bool,
    rating: Option<LikeStatus>,
    width: usize,
) -> String {
    let dur = track
        .duration_secs
        .map(format_secs)
        .unwrap_or_else(|| "--:--".to_string());
    let prefix = if is_playing {
        format!("▶ {:02} ", index)
    } else {
        format!("  {:02} ", index)
    };
    let marker = match rating {
        Some(LikeStatus::Like) => "♥ ",
        Some(LikeStatus::Dislike) => "✕ ",
        _ => "",
    };
    let label = format!("{} — {}", track.title, track.artist);
    let fixed_cols = prefix.width() + marker.width() + dur.width() + 2;
    let max_label = width.saturating_sub(fixed_cols).max(10);
    let truncated = truncate_str(&label, max_label);
    let pad = max_label.saturating_sub(truncated.width());
    format!("{prefix}{marker}{truncated}{} {dur}", " ".repeat(pad))
}

fn format_track_item<'a>(
    index: usize,
    track: &Track,
    is_playing: bool,
    rating: Option<LikeStatus>,
    width: usize,
) -> ListItem<'a> {
    let line_str = format_track_line(index, track, is_playing, rating, width);

    let style = if is_playing {
        Style::default()
            .fg(AMBER_BRIGHT)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(AMBER_MAIN)
    };
    ListItem::new(Line::from(Span::styled(line_str, style)))
}

fn text_item(text: &str, width: usize, style: Style) -> ListItem<'static> {
    ListItem::new(Line::from(Span::styled(
        truncate_str(text, width.max(12)),
        style,
    )))
}

fn format_album_item<'a>(index: usize, album: &AlbumSummary, width: usize) -> ListItem<'a> {
    let yr = album
        .year
        .map(|y| y.to_string())
        .unwrap_or_else(|| "----".to_string());
    let label = format!("  {:02} {} — {} ({})", index, album.title, album.artist, yr);
    let truncated = truncate_str(&label, width.max(12));
    ListItem::new(Line::from(Span::styled(
        truncated,
        Style::default().fg(AMBER_MAIN),
    )))
}

fn format_playlist_item<'a>(
    index: usize,
    playlist: &PlaylistSummary,
    width: usize,
) -> ListItem<'a> {
    let count = playlist
        .track_count
        .map(|n| format!(" ({n} tracks)"))
        .unwrap_or_default();
    let label = format!(
        "  {index:02} {} — {}{count}",
        playlist.title, playlist.owner
    );
    ListItem::new(Line::from(Span::styled(
        truncate_str(&label, width.max(12)),
        Style::default().fg(AMBER_MAIN),
    )))
}

fn truncate_str(s: &str, max_cols: usize) -> String {
    if s.width() <= max_cols {
        return s.to_string();
    }
    if max_cols == 0 {
        return String::new();
    }
    if max_cols == 1 {
        return "…".to_string();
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

fn format_secs(total: u32) -> String {
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_track(title: &str, artist: &str, secs: u32) -> Track {
        Track {
            id: "test_id".to_string(),
            title: title.to_string(),
            artist: artist.to_string(),
            album: None,
            duration_secs: Some(secs),
            cover_url: None,
        }
    }

    #[test]
    fn cjk_and_fullwidth_tracks_align_duration_to_same_column_as_ascii() {
        let width = 76usize;
        let ascii = sample_track("Obsessed", "Ayumu Imazu", 245);
        let jp_short = sample_track("絆ノ奇跡", "THE FIRST TAKE", 284);
        let jp_long = sample_track(
            "【Cover】シルシ／LiSA Covered by ハコニワリリィ",
            "MARUMOCHI from HoneyWorks",
            312,
        );

        let line_ascii = format_track_line(13, &ascii, false, None, width);
        let line_jp_short = format_track_line(5, &jp_short, false, Some(LikeStatus::Like), width);
        let line_jp_long = format_track_line(25, &jp_long, false, None, width);

        assert_eq!(line_ascii.width(), width - 1);
        assert_eq!(line_jp_short.width(), width - 1);
        assert_eq!(line_jp_long.width(), width - 1);
        assert!(line_ascii.ends_with(" 04:05"));
        assert!(line_jp_short.ends_with(" 04:44"));
        assert!(line_jp_long.ends_with(" 05:12"));
        assert!(line_jp_long.contains('…'));
    }

    #[test]
    fn truncate_str_respects_display_columns() {
        // Each Japanese char is 2 columns: "幾田りら" = 8 cols
        assert_eq!(truncate_str("幾田りら", 8), "幾田りら");
        let t = truncate_str("幾田りら - スパークル", 8);
        assert!(t.width() <= 8);
        assert!(t.ends_with('…'));
        assert_eq!(truncate_str("幾田りら", 1), "…");
        assert_eq!(truncate_str("幾田りら", 0), "");
    }
}
