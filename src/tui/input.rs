use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use zeroize::{Zeroize, Zeroizing};

use super::artist::{ArtistRow, artist_rows};
use super::{AsyncEvent, FocusPane, InputMode, LibrarySection, Screen, Tab, TuiApp, error_text};
use crate::media_keys::OsMediaEvent;
use crate::ytm::LikeStatus;

impl TuiApp {
    pub(super) fn catalog_len(&self) -> usize {
        if let Some(alb) = &self.selected_album {
            return alb.tracks.len();
        }
        match self.tab {
            Tab::Songs => self.songs.len(),
            Tab::Albums => self.albums.len(),
            Tab::Library => match self.library_section {
                LibrarySection::SavedAlbums => self.library_albums.len(),
                LibrarySection::Playlists => self.library_playlists.len(),
                _ => self.library_tracks.len(),
            },
            Tab::Auth => 0,
            Tab::Artists => match self.visible_artist() {
                Some(artist) => artist_rows(artist).len(),
                None => self.artists.len(),
            },
        }
    }

    pub(super) fn move_selection(&mut self, delta: isize) {
        let len = match self.focus {
            FocusPane::Catalog => self.catalog_len(),
            FocusPane::Queue => self.player.queue().upcoming().len(),
        };
        let state = match self.focus {
            FocusPane::Catalog => &mut self.catalog_state,
            FocusPane::Queue => &mut self.queue_state,
        };
        if len == 0 {
            state.select(None);
            return;
        }
        let cur = state.selected().unwrap_or(0) as isize;
        let next = (cur + delta).clamp(0, (len - 1) as isize) as usize;
        state.select(Some(next));
    }

    pub(super) fn activate_selected(&mut self) {
        match self.focus {
            FocusPane::Queue => {
                if let Some(idx) = self.queue_state.selected() {
                    let effects = self.player.jump_to(idx);
                    self.run_effects(effects);
                }
            }
            FocusPane::Catalog => {
                let Some(idx) = self.catalog_state.selected() else {
                    return;
                };
                if let Some(alb) = self.selected_album.clone() {
                    if idx < alb.tracks.len() {
                        let effects = self.player.play_list(alb.tracks, idx, alb.playlist_id);
                        self.run_effects(effects);
                    }
                    return;
                }
                match self.tab {
                    Tab::Songs => {
                        if let Some(track) = self.songs.get(idx).cloned() {
                            let effects = self.player.play_single(track);
                            self.run_effects(effects);
                        }
                    }
                    Tab::Albums => {
                        if let Some(alb) = self.albums.get(idx) {
                            self.open_album(alb.id.clone());
                        }
                    }
                    Tab::Library => match self.library_section {
                        LibrarySection::SavedAlbums => {
                            if let Some(alb) = self.library_albums.get(idx) {
                                self.open_album(alb.id.clone());
                            }
                        }
                        LibrarySection::Playlists => {
                            if let Some(playlist) = self.library_playlists.get(idx) {
                                self.open_playlist(playlist.id.clone());
                            }
                        }
                        LibrarySection::Liked => {
                            if idx < self.library_tracks.len() {
                                let effects =
                                    self.player
                                        .play_list(self.library_tracks.clone(), idx, None);
                                self.run_effects(effects);
                            }
                        }
                        LibrarySection::History => {
                            if let Some(track) = self.library_tracks.get(idx).cloned() {
                                let effects = self.player.play_single(track);
                                self.run_effects(effects);
                            }
                        }
                    },
                    Tab::Auth => {}
                    Tab::Artists if self.selected_artist.is_some() => self.activate_artist_row(idx),
                    Tab::Artists => {
                        if let Some(artist) = self.artists.get(idx) {
                            self.open_artist(artist.id.clone());
                        }
                    }
                }
            }
        }
    }

    pub(super) fn enqueue_selected(&mut self) {
        if self.focus != FocusPane::Catalog {
            return;
        }
        let Some(idx) = self.catalog_state.selected() else {
            return;
        };
        let track = if let Some(alb) = &self.selected_album {
            alb.tracks.get(idx).cloned()
        } else if let Some(artist) = self.visible_artist() {
            match artist_rows(artist).get(idx) {
                Some(ArtistRow::Track(_, track)) => Some((*track).clone()),
                _ => None,
            }
        } else {
            match self.tab {
                Tab::Songs => self.songs.get(idx).cloned(),
                Tab::Library
                    if matches!(
                        self.library_section,
                        LibrarySection::History | LibrarySection::Liked
                    ) =>
                {
                    self.library_tracks.get(idx).cloned()
                }
                _ => None,
            }
        };
        if let Some(t) = track {
            self.status_line = format!("QUEUED: {}", t.title);
            self.player.enqueue(t);
        }
    }

    pub(super) fn handle_os_media(&mut self, ev: OsMediaEvent) {
        let effects = match ev {
            OsMediaEvent::Play => self.player.play(),
            OsMediaEvent::Pause => self.player.pause(),
            OsMediaEvent::Toggle => self.player.toggle_pause(),
            OsMediaEvent::Next => self.player.skip_next(),
            OsMediaEvent::Previous => self.player.previous(),
            OsMediaEvent::Stop => self.player.stop(),
            OsMediaEvent::SeekTo(position) => self.player.seek_to(position),
            OsMediaEvent::SeekBySecs(delta) => self.player.seek_by(delta),
        };
        self.run_effects(effects);
    }

    pub(super) fn handle_key(&mut self, key: KeyEvent) {
        if key.kind != KeyEventKind::Press {
            return;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.cancel_browser_login();
            self.should_quit = true;
            return;
        }

        if self.screen == Screen::Login && self.input_mode == InputMode::Normal {
            match key.code {
                KeyCode::Char('q') => {
                    self.cancel_browser_login();
                    self.should_quit = true;
                }
                KeyCode::Enter | KeyCode::Char('g') => self.start_browser_login(),
                KeyCode::Char('u') if self.available_update.is_some() => self.start_update(),
                KeyCode::Char('o') => self.start_oauth_login(),
                KeyCode::Char('i') => self.start_cookie_file_import(),
                KeyCode::Char('c') if !self.auth_busy => {
                    self.cookie_input.zeroize();
                    self.input_mode = InputMode::PasteCookie;
                }
                KeyCode::Esc => {
                    if !self.cancel_browser_login() && !self.auth_busy {
                        self.screen = Screen::Main;
                        self.status_line =
                            "GUEST MODE // PRESS '/' TO SEARCH OR '4' TO SIGN IN".to_string();
                    }
                }
                KeyCode::Char('s') if !self.auth_busy => {
                    self.screen = Screen::Main;
                    self.status_line =
                        "GUEST MODE // PRESS '/' TO SEARCH OR '4' TO SIGN IN".to_string();
                }
                _ => {}
            }
            return;
        }

        if self.player_view
            && self.input_mode == InputMode::Normal
            && self.handle_player_view_key(key)
        {
            return;
        }

        match self.input_mode {
            InputMode::Search => match key.code {
                KeyCode::Esc => self.input_mode = InputMode::Normal,
                KeyCode::Enter => {
                    self.input_mode = InputMode::Normal;
                    self.spawn_search();
                }
                KeyCode::Backspace => {
                    self.search_input.pop();
                }
                KeyCode::Char(c) => self.search_input.push(c),
                _ => {}
            },
            InputMode::PasteCookie => match key.code {
                KeyCode::Esc => {
                    self.cookie_input.zeroize();
                    self.input_mode = InputMode::Normal;
                }
                KeyCode::Enter => {
                    self.input_mode = InputMode::Normal;
                    let raw = Zeroizing::new(std::mem::take(&mut self.cookie_input));
                    self.cookie_input.zeroize();
                    if !raw.trim().is_empty() && !self.auth_busy {
                        self.auth_busy = true;
                        self.auth_feedback = Some("FILTERING & VALIDATING SESSION...".into());
                        let ytm = self.ytm.clone();
                        let tx = self.tx.clone();
                        tokio::spawn(async move {
                            let res = ytm
                                .login_with_cookie_input(&raw)
                                .await
                                .map(|st| {
                                    format!(
                                        "AUTH OK // DPAPI ({} KEPT, {} STRIPPED)",
                                        st.kept, st.dropped
                                    )
                                })
                                .map_err(error_text);
                            let _ = tx.send(AsyncEvent::AuthDone(res));
                        });
                    }
                }
                KeyCode::Backspace => {
                    self.cookie_input.pop();
                }
                KeyCode::Char(c) => self.cookie_input.push(c),
                _ => {}
            },
            InputMode::Help => self.input_mode = InputMode::Normal,
            InputMode::Normal => match key.code {
                KeyCode::Char('v') => self.open_player_view(),
                KeyCode::Char('?') => self.input_mode = InputMode::Help,
                KeyCode::Char('q') => {
                    self.cancel_browser_login();
                    self.should_quit = true;
                }
                KeyCode::Char('/') | KeyCode::Char('s') => {
                    self.search_input.clear();
                    self.input_mode = InputMode::Search;
                }
                KeyCode::Char('1') | KeyCode::F(1) => {
                    self.tab = Tab::Songs;
                    self.selected_album = None;
                    self.focus = FocusPane::Catalog;
                    self.catalog_state.select(Some(0));
                }
                KeyCode::Char('2') | KeyCode::F(2) => {
                    self.tab = Tab::Albums;
                    self.selected_album = None;
                    self.focus = FocusPane::Catalog;
                    self.catalog_state.select(Some(0));
                }
                KeyCode::Char('3') | KeyCode::F(3) => {
                    self.tab = Tab::Library;
                    self.selected_album = None;
                    self.focus = FocusPane::Catalog;
                    self.catalog_state.select(Some(0));
                    self.load_library(self.library_section);
                }
                KeyCode::Char('4') | KeyCode::F(4) => {
                    self.tab = Tab::Auth;
                    self.selected_album = None;
                    self.focus = FocusPane::Catalog;
                }
                KeyCode::Char('5') | KeyCode::F(5) => {
                    self.tab = Tab::Artists;
                    self.selected_album = None;
                    self.selected_artist = None;
                    self.focus = FocusPane::Catalog;
                    self.catalog_state.select(Some(0));
                }
                KeyCode::Tab => {
                    self.focus = match self.focus {
                        FocusPane::Catalog => FocusPane::Queue,
                        FocusPane::Queue => FocusPane::Catalog,
                    };
                }
                KeyCode::Up | KeyCode::Char('k') => self.move_selection(-1),
                KeyCode::Down | KeyCode::Char('j') => self.move_selection(1),
                KeyCode::Enter => self.activate_selected(),
                KeyCode::Esc | KeyCode::Backspace => {
                    if key.code == KeyCode::Esc && self.cancel_browser_login() {
                        return;
                    }
                    self.go_back();
                }
                KeyCode::Char(' ') => self.handle_os_media(OsMediaEvent::Toggle),
                KeyCode::Char('n') => self.handle_os_media(OsMediaEvent::Next),
                KeyCode::Char('p') => self.handle_os_media(OsMediaEvent::Previous),
                KeyCode::Left => self.handle_os_media(OsMediaEvent::SeekBySecs(-10)),
                KeyCode::Right => self.handle_os_media(OsMediaEvent::SeekBySecs(10)),
                KeyCode::Char('+') | KeyCode::Char('=') => {
                    self.settings.volume = (self.settings.volume + 0.05).clamp(0.0, 1.0);
                    self.audio.set_volume(self.settings.volume);
                    self.paths.save_settings(&self.settings);
                }
                KeyCode::Char('-') => {
                    self.settings.volume = (self.settings.volume - 0.05).clamp(0.0, 1.0);
                    self.audio.set_volume(self.settings.volume);
                    self.paths.save_settings(&self.settings);
                }
                KeyCode::Char('a') => {
                    let next = !self.player.queue().autoplay_enabled;
                    self.settings.autoplay_enabled = next;
                    self.paths.save_settings(&self.settings);
                    let effects = self.player.set_autoplay(next);
                    self.run_effects(effects);
                }
                KeyCode::Char('L') | KeyCode::Char('f') => {
                    self.rate_current_track(LikeStatus::Like);
                }
                KeyCode::Char('D') => {
                    self.rate_current_track(LikeStatus::Dislike);
                }
                KeyCode::Char('u') if self.available_update.is_some() => {
                    self.start_update();
                }
                KeyCode::Char('e') => self.enqueue_selected(),
                KeyCode::Char('d') | KeyCode::Char('x') if self.focus == FocusPane::Queue => {
                    if let Some(idx) = self.queue_state.selected() {
                        let effects = self.player.remove_upcoming(idx);
                        self.run_effects(effects);
                    }
                }
                // Subcomandos de Biblioteca
                KeyCode::Char('h') if self.tab == Tab::Library => {
                    self.load_library(LibrarySection::History);
                }
                KeyCode::Char('l') if self.tab == Tab::Library => {
                    self.load_library(LibrarySection::Liked);
                }
                KeyCode::Char('b') if self.tab == Tab::Library => {
                    self.load_library(LibrarySection::SavedAlbums);
                }
                KeyCode::Char('m') if self.tab == Tab::Library => {
                    self.load_library(LibrarySection::Playlists);
                }
                // Subcomandos de Autenticación / DPAPI
                KeyCode::Char('g') if self.tab == Tab::Auth && !self.auth_busy => {
                    self.start_browser_login();
                }
                KeyCode::Char('i') if self.tab == Tab::Auth && !self.auth_busy => {
                    self.start_cookie_file_import();
                }
                KeyCode::Char('c') if self.tab == Tab::Auth && !self.auth_busy => {
                    self.cookie_input.zeroize();
                    self.input_mode = InputMode::PasteCookie;
                }
                KeyCode::Char('t') if self.tab == Tab::Auth => {
                    self.delete_cookie_file = !self.delete_cookie_file;
                }
                KeyCode::Char('o') if self.tab == Tab::Auth && !self.auth_busy => {
                    self.start_oauth_login();
                }
                KeyCode::Char('x') if self.tab == Tab::Auth && !self.auth_busy => {
                    self.start_logout();
                }
                _ => {}
            },
        }
    }
}
