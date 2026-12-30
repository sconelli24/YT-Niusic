use std::time::{Duration, Instant};

use tokio::sync::oneshot;

use super::{AsyncEvent, LibrarySection, Screen, Tab, TuiApp, error_text};
use crate::audio::PlaybackStatus;
use crate::browser_auth::open_url_in_default_browser;
use crate::playback::Effect;
use crate::queue::{RadioFetchRequest, RadioSeed};
use crate::updater::{CURRENT_VERSION, download_and_install_update};
use crate::ytm::LikeStatus;

impl TuiApp {
    pub(super) fn start_browser_login(&mut self) {
        if self.auth_busy {
            return;
        }
        let (cancel_tx, cancel_rx) = oneshot::channel();
        self.login_cancel = Some(cancel_tx);
        self.auth_busy = true;
        self.session_expired = false;
        self.auth_feedback = Some("OPENING GOOGLE SIGN-IN WINDOW... [ESC TO CANCEL]".to_string());
        self.status_line = "GOOGLE SIGN-IN IN PROGRESS... [ESC TO CANCEL]".to_string();

        let ytm = self.ytm.clone();
        let data_dir = self.paths.data_dir.clone();
        let tx = self.tx.clone();
        let tx_prog = self.tx.clone();

        tokio::spawn(async move {
            let res = ytm
                .login_with_browser(&data_dir, cancel_rx, move |msg| {
                    let _ = tx_prog.send(AsyncEvent::AuthProgress(msg));
                })
                .await
                .map(|st| {
                    format!(
                        "GOOGLE AUTH OK // SAVED IN DPAPI ({} KEPT, {} STRIPPED)",
                        st.kept, st.dropped
                    )
                })
                .map_err(error_text);
            let _ = tx.send(AsyncEvent::AuthDone(res));
        });
    }

    pub(super) fn cancel_browser_login(&mut self) -> bool {
        if let Some(cancel_tx) = self.login_cancel.take() {
            let _ = cancel_tx.send(());
            self.auth_feedback = Some("CANCELLING GOOGLE SIGN-IN...".to_string());
            true
        } else {
            false
        }
    }

    pub(super) fn start_cookie_file_import(&mut self) {
        if self.auth_busy {
            return;
        }
        let ytm = self.ytm.clone();
        let tx = self.tx.clone();
        let del = self.delete_cookie_file;
        self.auth_busy = true;
        self.auth_feedback = Some("OPENING FILE DIALOG FOR cookies.txt...".into());
        tokio::spawn(async move {
            let picked = rfd::AsyncFileDialog::new()
                .set_title("Seleccionar cookies.txt de YouTube Music")
                .add_filter("Cookies", &["txt"])
                .pick_file()
                .await
                .map(|f| f.path().to_path_buf());
            if let Some(path) = picked {
                let res = ytm
                    .login_with_cookie_file(&path, del)
                    .await
                    .map(|st| {
                        format!(
                            "AUTH OK // DPAPI ({} KEPT, {} STRIPPED){}",
                            st.kept,
                            st.dropped,
                            if del { " // .TXT WIPED" } else { "" }
                        )
                    })
                    .map_err(error_text);
                let _ = tx.send(AsyncEvent::AuthDone(res));
            } else {
                let _ = tx.send(AsyncEvent::AuthDone(Ok("IMPORT CANCELLED".into())));
            }
        });
    }

    pub(super) fn start_oauth_login(&mut self) {
        if self.auth_busy {
            return;
        }
        self.auth_busy = true;
        self.auth_feedback = Some("REQUESTING GOOGLE TV OAUTH CODE...".into());
        let ytm = self.ytm.clone();
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let res = ytm.start_oauth().await.map_err(error_text);
            let _ = tx.send(AsyncEvent::OAuthStarted(res));
        });
    }

    pub(super) fn start_logout(&mut self) {
        if self.auth_busy {
            return;
        }
        self.auth_busy = true;
        self.oauth_pending = None;
        self.session_expired = false;
        let ytm = self.ytm.clone();
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let res = ytm
                .logout_all()
                .await
                .map(|_| "SESSION CLEARED FROM DPAPI STORAGE".to_string())
                .map_err(error_text);
            let _ = tx.send(AsyncEvent::AuthDone(res));
        });
    }

    pub(super) fn start_update(&mut self) {
        if self.updating {
            return;
        }
        let Some(info) = self.available_update.clone() else {
            return;
        };
        self.updating = true;
        let msg = format!("DOWNLOADING UPDATE v{}...", info.version);
        self.status_line = msg.clone();
        if self.screen == Screen::Login || self.tab == Tab::Auth {
            self.auth_feedback = Some(msg);
        }

        let tx = self.tx.clone();
        tokio::spawn(async move {
            let res = download_and_install_update(&info).await.map_err(error_text);
            let _ = tx.send(AsyncEvent::UpdateFinished(res));
        });
    }

    pub(super) fn spawn_search(&mut self) {
        let q = self.search_input.trim().to_string();
        if q.is_empty() {
            return;
        }
        self.searching = true;
        self.selected_album = None;
        self.selected_artist = None;
        if matches!(self.tab, Tab::Auth | Tab::Library) {
            self.tab = Tab::Songs;
        }
        self.status_line = format!("SEARCHING: '{q}'...");

        let ytm1 = self.ytm.clone();
        let tx1 = self.tx.clone();
        let q1 = q.clone();
        tokio::spawn(async move {
            let res = ytm1.search_songs(&q1).await.map_err(error_text);
            let _ = tx1.send(AsyncEvent::SongsLoaded(res));
        });

        let ytm3 = self.ytm.clone();
        let tx3 = self.tx.clone();
        let q3 = q.clone();
        tokio::spawn(async move {
            let res = ytm3.search_artists(&q3).await.map_err(error_text);
            let _ = tx3.send(AsyncEvent::ArtistsLoaded(res));
        });

        let ytm2 = self.ytm.clone();
        let tx2 = self.tx.clone();
        tokio::spawn(async move {
            let res = ytm2.search_albums(&q).await.map_err(error_text);
            let _ = tx2.send(AsyncEvent::AlbumsLoaded(res));
        });
    }

    pub(super) fn load_library(&mut self, sec: LibrarySection) {
        if !self.auth_status.has_cookie {
            return;
        }
        self.library_section = sec;
        self.loading_library = true;
        self.selected_album = None;
        let ytm = self.ytm.clone();
        let tx = self.tx.clone();
        tokio::spawn(async move {
            match sec {
                LibrarySection::History => {
                    let res = ytm.get_history().await.map_err(error_text);
                    let _ = tx.send(AsyncEvent::LibraryTracksLoaded(sec, res));
                }
                LibrarySection::Liked => {
                    let res = ytm.get_liked_tracks().await.map_err(error_text);
                    let _ = tx.send(AsyncEvent::LibraryTracksLoaded(sec, res));
                }
                LibrarySection::SavedAlbums => {
                    let res = ytm.get_saved_albums().await.map_err(error_text);
                    let _ = tx.send(AsyncEvent::LibraryAlbumsLoaded(res));
                }
                LibrarySection::Playlists => {
                    let res = ytm.get_saved_playlists().await.map_err(error_text);
                    let _ = tx.send(AsyncEvent::LibraryPlaylistsLoaded(res));
                }
            }
        });
    }

    /// Carga en segundo plano las canciones con Me gusta, para marcarlas en todas las listas.
    pub(super) fn load_likes(&self) {
        let ytm = self.ytm.clone();
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let res = ytm.get_liked_tracks().await.map_err(error_text);
            let _ = tx.send(AsyncEvent::LikesLoaded(res));
        });
    }

    /// Cierra la carga de una sección. Devuelve `false` si el usuario ya cambió a otra.
    fn finish_library_load(&mut self, sec: LibrarySection) -> bool {
        if sec != self.library_section {
            return false;
        }
        self.loading_library = false;
        if self.tab == Tab::Library && self.selected_album.is_none() {
            self.catalog_state.select(Some(0));
        }
        true
    }

    pub(super) fn open_album(&mut self, album_id: String) {
        self.loading_album = true;
        self.status_line = "LOADING ALBUM TRACKS...".to_string();
        let ytm = self.ytm.clone();
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let res = ytm.get_album(&album_id).await.map_err(error_text);
            let _ = tx.send(AsyncEvent::AlbumDetailLoaded(res));
        });
    }

    pub(super) fn open_artist(&mut self, artist_id: String) {
        self.loading_album = true;
        self.status_line = "LOADING ARTIST...".to_string();
        let ytm = self.ytm.clone();
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let res = ytm.get_artist(&artist_id).await.map_err(error_text);
            let _ = tx.send(AsyncEvent::ArtistDetailLoaded(res));
        });
    }

    pub(super) fn open_playlist(&mut self, playlist_id: String) {
        self.loading_album = true;
        self.status_line = "LOADING PLAYLIST TRACKS...".to_string();
        let ytm = self.ytm.clone();
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let res = ytm.get_playlist(&playlist_id).await.map_err(error_text);
            let _ = tx.send(AsyncEvent::AlbumDetailLoaded(res));
        });
    }

    /// Ejecuta lo que decidió el controlador de reproducción.
    pub(super) fn run_effects(&mut self, effects: Vec<Effect>) {
        for effect in effects {
            match effect {
                Effect::TrackChanged(track) => {
                    self.media_keys
                        .update_metadata(&track, self.player.duration());
                    self.media_keys
                        .update_playback(true, false, Some(Duration::ZERO));
                    self.last_media_status = PlaybackStatus::Buffering;
                    self.load_track_rating(track.id);
                }
                Effect::StopAudio => self.audio.stop(),
                Effect::Pause => self.audio.pause(),
                Effect::Resume => self.audio.resume(),
                Effect::Seek(position) => self.audio.seek(position),
                Effect::ResolveStream {
                    request_id,
                    track_id,
                } => {
                    let ytm = self.ytm.clone();
                    let tx = self.tx.clone();
                    tokio::spawn(async move {
                        let result = ytm
                            .resolve_audio_stream(&track_id)
                            .await
                            .map_err(error_text);
                        let _ = tx.send(AsyncEvent::StreamResolved {
                            request_id,
                            track_id,
                            result,
                        });
                    });
                }
                Effect::PlayStream { track_id, stream } => {
                    self.audio.play_stream(track_id.clone(), stream);
                    self.sync_playback_history(&track_id);
                }
                Effect::Prefetch { track_id } => {
                    let ytm = self.ytm.clone();
                    let tx = self.tx.clone();
                    tokio::spawn(async move {
                        let result = ytm
                            .resolve_audio_stream(&track_id)
                            .await
                            .map_err(error_text);
                        let _ = tx.send(AsyncEvent::PrefetchResolved { track_id, result });
                    });
                }
                Effect::FetchRadio {
                    request_id,
                    request,
                } => self.fetch_radio(request_id, request),
                Effect::DurationChanged => {
                    if let Some(track) = self.player.queue().current() {
                        self.media_keys
                            .update_metadata(track, self.player.duration());
                    }
                }
                Effect::Status(text) => self.status_line = text,
            }
        }
        self.sync_media_overlay();
        self.refresh_now_playing();
    }

    /// Refleja el estado de reproducción en el overlay multimedia del SO cuando cambia.
    fn sync_media_overlay(&mut self) {
        let status = self.player.status();
        if *status == self.last_media_status {
            return;
        }
        // El aviso de carga termina con ella; otros mensajes más recientes se conservan
        if *status != PlaybackStatus::Buffering
            && let Some(track) = self.status_line.strip_prefix("BUFFERING: ")
        {
            self.status_line = format!("TRACK: {track}");
        }
        let position = Some(self.player.position());
        match status {
            PlaybackStatus::Playing => self.media_keys.update_playback(true, false, position),
            PlaybackStatus::Paused => self.media_keys.update_playback(false, false, position),
            PlaybackStatus::Idle | PlaybackStatus::Error(_) => {
                self.media_keys.update_playback(false, true, None);
            }
            PlaybackStatus::Buffering => {}
        }
        self.last_media_status = status.clone();
    }

    fn load_track_rating(&mut self, track_id: String) {
        if !self.auth_status.has_cookie {
            self.rating_loading_for = None;
            return;
        }
        self.rating_loading_for = Some(track_id.clone());
        let ytm = self.ytm.clone();
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let result = ytm
                .get_track_like_status(&track_id)
                .await
                .map_err(error_text);
            let _ = tx.send(AsyncEvent::TrackRatingLoaded { track_id, result });
        });
    }

    fn fetch_radio(&self, request_id: u64, request: RadioFetchRequest) {
        let ytm = self.ytm.clone();
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let (result, fallback_seed) = match request {
                RadioFetchRequest::None => return,
                RadioFetchRequest::Initial(RadioSeed::Track(id)) => {
                    (ytm.get_radio_for_track(&id).await, None)
                }
                RadioFetchRequest::Initial(RadioSeed::Playlist(id)) => {
                    (ytm.get_radio_for_playlist(&id).await, None)
                }
                RadioFetchRequest::Continuation {
                    token,
                    visitor_data,
                    fallback_seed,
                } => (
                    ytm.get_radio_continuation(&token, visitor_data.as_deref())
                        .await,
                    fallback_seed,
                ),
            };
            let _ = tx.send(AsyncEvent::RadioLoaded {
                request_id,
                result: result.map_err(error_text),
                fallback_seed,
            });
        });
    }

    pub(super) fn tick(&mut self) {
        let effects = self.player.on_engine_snapshot(self.audio.poll_snapshot());
        self.run_effects(effects);

        if let Some(session) = self.oauth_pending.clone() {
            let interval = Duration::from_secs(session.code.interval.max(3) as u64);
            if self.last_oauth_poll.elapsed() >= interval {
                self.last_oauth_poll = Instant::now();
                let ytm = self.ytm.clone();
                let tx = self.tx.clone();
                tokio::spawn(async move {
                    let res = ytm.poll_oauth(&session).await.map_err(error_text);
                    let _ = tx.send(AsyncEvent::OAuthPolled(res));
                });
            }
        }
    }

    /// Registra la pista en el historial de YouTube Music (vía `videostatsPlaybackUrl`)
    /// y la refleja inmediatamente al inicio del historial local si está abierto.
    pub(super) fn sync_playback_history(&mut self, track_id: &str) {
        if self.library_section == LibrarySection::History
            && let Some(curr) = self.player.queue().current().cloned()
            && curr.id == track_id
        {
            self.library_tracks.retain(|t| t.id != curr.id);
            self.library_tracks.insert(0, curr);
        }

        if !self.auth_status.has_cookie {
            return;
        }

        let ytm = self.ytm.clone();
        let tid = track_id.to_string();
        tokio::spawn(async move {
            if let Err(e) = ytm.record_playback_history(&tid).await {
                tracing::debug!("No se pudo sincronizar historial en YTM para {tid}: {e}");
            }
        });
    }

    pub(super) fn rate_current_track(&mut self, desired: LikeStatus) {
        if !self.auth_status.has_cookie {
            self.status_line =
                "LOGIN REQUIRED // PRESS [4] TO SIGN IN WITH GOOGLE TO RATE".to_string();
            return;
        }
        if self.rating_saving {
            return;
        }
        let Some(curr) = self.player.queue().current().cloned() else {
            return;
        };
        let previous = self.track_ratings.get(&curr.id).copied();
        let target = if previous == Some(desired) {
            LikeStatus::Indifferent
        } else {
            desired
        };
        self.track_ratings.insert(curr.id.clone(), target);
        self.rating_saving = true;

        let ytm = self.ytm.clone();
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let res = ytm.rate_track(&curr.id, target).await.map_err(error_text);
            let _ = tx.send(AsyncEvent::TrackRatingSaved {
                track_id: curr.id,
                target,
                previous,
                result: res,
            });
        });
    }

    pub(super) fn handle_async(&mut self, ev: AsyncEvent) {
        match ev {
            AsyncEvent::SongsLoaded(res) => {
                self.searching = false;
                match res {
                    Ok(tracks) => {
                        if self.tab != Tab::Artists {
                            self.status_line = format!("FOUND {} SONGS", tracks.len());
                            self.catalog_state.select(Some(0));
                        }
                        self.songs = tracks;
                    }
                    Err(e) => self.status_line = format!("ERR: {e}"),
                }
            }
            AsyncEvent::AlbumsLoaded(res) => {
                self.searching = false;
                match res {
                    Ok(albums) => self.albums = albums,
                    Err(e) => self.status_line = format!("ERR: {e}"),
                }
            }
            AsyncEvent::ArtistsLoaded(res) => {
                self.searching = false;
                match res {
                    Ok(artists) => {
                        if self.tab == Tab::Artists {
                            self.status_line = format!("FOUND {} ARTISTS", artists.len());
                            self.catalog_state.select(Some(0));
                        }
                        self.artists = artists;
                    }
                    Err(e) => self.status_line = format!("ERR: {e}"),
                }
            }
            AsyncEvent::ArtistDetailLoaded(res) => {
                self.loading_album = false;
                match res {
                    Ok(artist) => {
                        self.status_line =
                            format!("ARTIST: {} ({} RELEASES)", artist.name, artist.albums.len());
                        self.selected_artist = Some(artist);
                        if self.visible_artist().is_some() {
                            self.catalog_state.select(Some(0));
                        }
                    }
                    Err(e) => self.status_line = format!("ERR: {e}"),
                }
            }
            AsyncEvent::AlbumDetailLoaded(res) => {
                self.loading_album = false;
                match res {
                    Ok(detail) => {
                        self.status_line = format!(
                            "{}: {} ({} TRACKS)",
                            detail.summary.album_type.to_uppercase(),
                            detail.summary.title,
                            detail.tracks.len()
                        );
                        self.selected_album = Some(detail);
                        self.catalog_state.select(Some(0));
                    }
                    Err(e) => self.status_line = format!("ERR: {e}"),
                }
            }
            AsyncEvent::LibraryTracksLoaded(sec, res) => {
                if self.finish_library_load(sec) {
                    match res {
                        Ok(tracks) => {
                            if sec == LibrarySection::Liked {
                                for t in &tracks {
                                    self.track_ratings.insert(t.id.clone(), LikeStatus::Like);
                                }
                            }
                            self.library_tracks = tracks;
                        }
                        Err(e) => self.status_line = format!("LIB ERR: {e}"),
                    }
                }
            }
            AsyncEvent::LikesLoaded(res) => {
                // Si falla ya quedó en el log. Lo calificado durante la carga es más reciente que la lista.
                if let Ok(tracks) = res
                    && self.auth_status.has_cookie
                {
                    for t in tracks {
                        self.track_ratings.entry(t.id).or_insert(LikeStatus::Like);
                    }
                }
            }
            AsyncEvent::LibraryAlbumsLoaded(res) => {
                self.finish_library_load(LibrarySection::SavedAlbums);
                match res {
                    Ok(albums) => self.library_albums = albums,
                    Err(e) => self.status_line = format!("LIB ERR: {e}"),
                }
            }
            AsyncEvent::LibraryPlaylistsLoaded(res) => {
                self.finish_library_load(LibrarySection::Playlists);
                match res {
                    Ok(playlists) => self.library_playlists = playlists,
                    Err(e) => self.status_line = format!("LIB ERR: {e}"),
                }
            }
            AsyncEvent::CoverLoaded { url, result } => self.on_cover_loaded(&url, result),
            AsyncEvent::LyricsLoaded { track_id, result } => {
                self.on_lyrics_loaded(&track_id, result);
            }
            AsyncEvent::StreamResolved {
                request_id,
                track_id,
                result,
            } => {
                let effects = self.player.on_stream_resolved(request_id, track_id, result);
                self.run_effects(effects);
            }
            AsyncEvent::PrefetchResolved { track_id, result } => {
                self.player.on_prefetch_resolved(track_id, result);
            }
            AsyncEvent::RadioLoaded {
                request_id,
                result,
                fallback_seed,
            } => {
                let effects = self
                    .player
                    .on_radio_loaded(request_id, result, fallback_seed);
                self.run_effects(effects);
            }
            AsyncEvent::AuthProgress(msg) => {
                self.auth_feedback = Some(msg.clone());
                self.status_line = msg;
            }
            AsyncEvent::SessionVerified(res) => match res {
                Ok(()) => {
                    self.session_expired = false;
                    self.status_line =
                        "DPAPI SESSION VERIFIED // PERSONALIZED RADIO READY".to_string();
                }
                Err(_) => {
                    self.session_expired = true;
                    self.status_line =
                        "SESSION EXPIRED // PRESS [4] THEN [g] TO SIGN IN WITH GOOGLE".to_string();
                }
            },
            AsyncEvent::AuthDone(res) => {
                self.auth_busy = false;
                self.login_cancel = None;
                self.auth_status = self.ytm.auth_status();
                match res {
                    Ok(msg) => {
                        self.auth_feedback = Some(msg.clone());
                        self.status_line = msg;
                        if self.auth_status.has_cookie {
                            self.session_expired = false;
                            if self.screen == Screen::Login {
                                self.screen = Screen::Main;
                                self.tab = Tab::Library;
                            }
                            self.load_library(self.library_section);
                            self.load_likes();
                        } else {
                            self.library_tracks.clear();
                            self.library_albums.clear();
                            self.library_playlists.clear();
                            self.track_ratings.clear();
                            self.rating_loading_for = None;
                        }
                    }
                    Err(e) => self.auth_feedback = Some(format!("ERR // {e}")),
                }
            }
            AsyncEvent::OAuthStarted(res) => {
                self.auth_busy = false;
                match res {
                    Ok(session) => {
                        let opened =
                            open_url_in_default_browser(&session.code.verification_url).is_ok();
                        let prefix = if opened { "BROWSER OPENED" } else { "OPEN" };
                        self.auth_feedback = Some(format!(
                            "{prefix} {} // ENTER CODE: {}",
                            session.code.verification_url, session.code.user_code
                        ));
                        self.oauth_pending = Some(session);
                        self.last_oauth_poll = Instant::now();
                    }
                    Err(e) => self.auth_feedback = Some(format!("OAUTH ERR // {e}")),
                }
            }
            AsyncEvent::OAuthPolled(res) => match res {
                Ok(true) => {
                    self.oauth_pending = None;
                    self.auth_status = self.ytm.auth_status();
                    self.auth_feedback = Some("OAUTH GOOGLE TV ACTIVE // DPAPI SAVED".into());
                    self.status_line = "OAUTH GOOGLE TV ACTIVE // DPAPI SAVED".into();
                    if self.screen == Screen::Login {
                        self.screen = Screen::Main;
                        self.tab = Tab::Songs;
                    }
                }
                Ok(false) => {}
                Err(e) => {
                    self.oauth_pending = None;
                    self.auth_feedback = Some(format!("OAUTH ENDED // {e}"));
                }
            },
            AsyncEvent::UpdateAvailable(info) => {
                let notice = format!(
                    "UPDATE AVAILABLE: v{} (CURRENT v{}) // PRESS [u] TO UPDATE",
                    info.version, CURRENT_VERSION
                );
                self.available_update = Some(info);
                self.status_line = notice;
            }
            AsyncEvent::UpdateFinished(res) => {
                self.updating = false;
                match res {
                    Ok(msg) => {
                        self.available_update = None;
                        self.status_line = msg.clone();
                        if self.screen == Screen::Login || self.tab == Tab::Auth {
                            self.auth_feedback = Some(msg);
                        }
                    }
                    Err(e) => {
                        let err_msg = format!("UPDATE ERR // {e}");
                        self.status_line = err_msg.clone();
                        if self.screen == Screen::Login || self.tab == Tab::Auth {
                            self.auth_feedback = Some(err_msg);
                        }
                    }
                }
            }
            AsyncEvent::TrackRatingLoaded { track_id, result } => {
                if self.rating_loading_for.as_deref() == Some(track_id.as_str()) {
                    self.rating_loading_for = None;
                }
                if let Ok(Some(status)) = result {
                    self.track_ratings.insert(track_id, status);
                }
            }
            AsyncEvent::TrackRatingSaved {
                track_id,
                target,
                previous,
                result,
            } => {
                self.rating_saving = false;
                match result {
                    Ok(()) => {
                        self.track_ratings.insert(track_id.clone(), target);
                        if self.library_section == LibrarySection::Liked
                            && target != LikeStatus::Like
                        {
                            self.library_tracks.retain(|t| t.id != track_id);
                            let len = self.library_tracks.len();
                            if len == 0 {
                                self.catalog_state.select(None);
                            } else if let Some(sel) = self.catalog_state.selected()
                                && sel >= len
                            {
                                self.catalog_state.select(Some(len - 1));
                            }
                        }
                    }
                    Err(e) => {
                        match previous {
                            Some(prev) => {
                                self.track_ratings.insert(track_id, prev);
                            }
                            None => {
                                self.track_ratings.remove(&track_id);
                            }
                        }
                        self.status_line = format!("RATE ERR: {e}");
                    }
                }
            }
        }
    }
}
