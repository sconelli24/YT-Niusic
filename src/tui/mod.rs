//! Interfaz de terminal.
//!
//! - `app`: acciones, tareas de red y ejecución de los efectos de reproducción.
//! - `input`: teclado, mouse y teclas multimedia.
//! - `render`: dibujo; `rows` arma las filas de las listas y `help`, los atajos.
//! - `artist`: página de un artista.
//! - `now_playing`: portada y letra de la canción que suena.

mod app;
mod artist;
mod help;
mod input;
mod now_playing;
mod render;
mod rows;

use std::collections::HashMap;
use std::io;
use std::time::{Duration, Instant};

use anyhow::Result;
use image::RgbImage;
use crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, MouseEventKind,
};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::widgets::ListState;
use tokio::sync::{mpsc, oneshot};

use self::now_playing::NowPlaying;
use crate::audio::{AudioEngine, PlaybackStatus};
use crate::browser_auth::detect_chromium_browser;
use crate::config::{AppPaths, AppSettings};
use crate::media_keys::{MediaKeysHandle, OsMediaEvent};
use crate::playback::PlaybackController;
use crate::queue::RadioSeed;
use crate::security::cleanup_stale_auth_profiles;
use crate::updater::{check_for_updates, cleanup_previous_update_artifacts, UpdateInfo};
use crate::ytm::{
    AlbumDetail, AlbumSummary, ArtistDetail, ArtistSummary, AuthStatus, LikeStatus, Lyrics,
    OAuthSession, PlaylistSummary, RadioPage, ResolvedAudio, Track, YtmClient,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Screen {

    Login,
    Main,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Songs,
    Albums,
    Library,
    Auth,
    Artists,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FocusPane {
    Catalog,
    Queue,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InputMode {
    Normal,
    Search,
    PasteCookie,
    Help,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LibrarySection {
    History,
    Liked,
    SavedAlbums,
    Playlists,
}

enum AsyncEvent {
    SongsLoaded(Result<Vec<Track>, String>),
    AlbumsLoaded(Result<Vec<AlbumSummary>, String>),
    ArtistsLoaded(Result<Vec<ArtistSummary>, String>),
    AlbumDetailLoaded(Result<AlbumDetail, String>),
    ArtistDetailLoaded(Result<ArtistDetail, String>),
    LibraryTracksLoaded(LibrarySection, Result<Vec<Track>, String>),
    /// Canciones con Me gusta, para marcarlas en todas las listas.
    LikesLoaded(Result<Vec<Track>, String>),
    LibraryAlbumsLoaded(Result<Vec<AlbumSummary>, String>),
    LibraryPlaylistsLoaded(Result<Vec<PlaylistSummary>, String>),
    CoverLoaded {
        url: String,
        result: Result<RgbImage, String>,
    },
    LyricsLoaded {
        track_id: String,
        result: Result<Option<Lyrics>, String>,
    },
    StreamResolved {
        request_id: u64,
        track_id: String,
        result: Result<ResolvedAudio, String>,
    },
    PrefetchResolved {
        track_id: String,
        result: Result<ResolvedAudio, String>,
    },
    RadioLoaded {
        request_id: u64,
        result: Result<RadioPage, String>,
        fallback_seed: Option<RadioSeed>,
    },
    AuthProgress(String),
    AuthDone(Result<String, String>),
    SessionVerified(Result<(), String>),
    OAuthStarted(Result<OAuthSession, String>),
    OAuthPolled(Result<bool, String>),
    UpdateAvailable(UpdateInfo),
    UpdateFinished(Result<String, String>),
    TrackRatingLoaded {
        track_id: String,
        result: Result<Option<LikeStatus>, String>,
    },
    TrackRatingSaved {
        track_id: String,
        target: LikeStatus,
        previous: Option<LikeStatus>,
        result: Result<(), String>,
    },
}

/// Convierte un error en texto para la interfaz, con toda su cadena de causas, y lo deja en el log.
fn error_text(e: anyhow::Error) -> String {
    let text = format!("{e:#}");
    tracing::warn!("{text}");
    text
}

struct TerminalGuard;

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(io::stdout(), LeaveAlternateScreen, DisableMouseCapture);
    }
}

struct TuiApp {
    paths: AppPaths,
    settings: AppSettings,
    ytm: YtmClient,
    audio: AudioEngine,
    media_keys: MediaKeysHandle,
    player: PlaybackController,
    /// Último estado comunicado al overlay multimedia del SO.
    last_media_status: PlaybackStatus,
    tx: mpsc::UnboundedSender<AsyncEvent>,

    screen: Screen,
    tab: Tab,
    focus: FocusPane,
    input_mode: InputMode,
    search_input: String,
    searching: bool,

    songs: Vec<Track>,
    albums: Vec<AlbumSummary>,
    artists: Vec<ArtistSummary>,
    selected_artist: Option<ArtistDetail>,
    selected_album: Option<AlbumDetail>,
    loading_album: bool,

    library_section: LibrarySection,
    library_tracks: Vec<Track>,
    library_albums: Vec<AlbumSummary>,
    library_playlists: Vec<PlaylistSummary>,
    loading_library: bool,

    catalog_state: ListState,
    queue_state: ListState,

    /// Pantalla de portada y letra, en lugar del catálogo y la cola.
    player_view: bool,
    now_playing: Option<NowPlaying>,

    status_line: String,

    auth_status: AuthStatus,
    session_expired: bool,
    detected_browser_name: Option<String>,
    login_cancel: Option<oneshot::Sender<()>>,
    cookie_input: String,
    delete_cookie_file: bool,
    auth_busy: bool,
    auth_feedback: Option<String>,
    oauth_pending: Option<OAuthSession>,
    last_oauth_poll: Instant,

    available_update: Option<UpdateInfo>,
    updating: bool,

    track_ratings: HashMap<String, LikeStatus>,
    rating_loading_for: Option<String>,
    rating_saving: bool,

    should_quit: bool,
}

impl TuiApp {
    fn new(
        paths: AppPaths,
        settings: AppSettings,
        ytm: YtmClient,
        audio: AudioEngine,
        media_keys: MediaKeysHandle,
        tx: mpsc::UnboundedSender<AsyncEvent>,
    ) -> Self {
        cleanup_stale_auth_profiles(&paths.data_dir);
        cleanup_previous_update_artifacts();

        let auth_status = ytm.auth_status();
        let detected_browser_name = detect_chromium_browser().map(|b| b.name);
        let screen = if auth_status.has_cookie || auth_status.has_oauth {
            Screen::Main
        } else {
            Screen::Login
        };
        let tab = if auth_status.has_cookie {
            Tab::Library
        } else {
            Tab::Songs
        };
        let status_line = if auth_status.has_cookie {
            "DPAPI SESSION LOADED // VERIFYING...".to_string()
        } else if auth_status.has_oauth {
            "OAUTH TV ACTIVE // PRESS '/' TO SEARCH".to_string()
        } else {
            "READY // SIGN IN WITH GOOGLE OR PRESS [ESC] FOR GUEST MODE".to_string()
        };

        let mut catalog_state = ListState::default();
        catalog_state.select(Some(0));
        let mut queue_state = ListState::default();
        queue_state.select(Some(0));

        let mut app = Self {
            paths,
            settings: settings.clone(),
            ytm,
            audio,
            media_keys,
            player: PlaybackController::new(settings.autoplay_enabled),
            last_media_status: PlaybackStatus::Idle,
            tx,
            screen,
            tab,
            focus: FocusPane::Catalog,
            input_mode: InputMode::Normal,
            search_input: String::new(),
            searching: false,
            songs: Vec::new(),
            albums: Vec::new(),
            artists: Vec::new(),
            selected_artist: None,
            selected_album: None,
            loading_album: false,
            library_section: LibrarySection::History,
            library_tracks: Vec::new(),
            library_albums: Vec::new(),
            library_playlists: Vec::new(),
            loading_library: false,
            catalog_state,
            queue_state,
            player_view: false,
            now_playing: None,
            status_line,
            auth_status,
            session_expired: false,
            detected_browser_name,
            login_cancel: None,
            cookie_input: String::new(),
            delete_cookie_file: true,
            auth_busy: false,
            auth_feedback: None,
            oauth_pending: None,
            last_oauth_poll: Instant::now(),
            available_update: None,
            updating: false,
            track_ratings: HashMap::new(),
            rating_loading_for: None,
            rating_saving: false,
            should_quit: false,
        };

        // Comprobación silenciosa de actualizaciones en GitHub Releases al arrancar
        let tx_upd = app.tx.clone();
        tokio::spawn(async move {
            if let Some(info) = check_for_updates().await {
                let _ = tx_upd.send(AsyncEvent::UpdateAvailable(info));
            }
        });

        if auth_status.has_cookie {
            app.load_library(LibrarySection::History);
            app.load_likes();
            let ytm_check = app.ytm.clone();
            let tx_check = app.tx.clone();
            tokio::spawn(async move {
                let res = ytm_check
                    .verify_cookie_session()
                    .await
                    .map_err(error_text);
                let _ = tx_check.send(AsyncEvent::SessionVerified(res));
            });
        }
        app
    }
}

/// Ejecuta la interfaz completa de terminal (TUI Amber Monochrome Console).
pub async fn run_tui(
    paths: AppPaths,
    settings: AppSettings,
    ytm: YtmClient,
    audio: AudioEngine,
) -> Result<()> {
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen, EnableMouseCapture)?;
    let _guard = TerminalGuard;

    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;
    terminal.clear()?;

    let (tx, mut rx) = mpsc::unbounded_channel::<AsyncEvent>();
    let (media_tx, mut media_rx) = mpsc::unbounded_channel::<OsMediaEvent>();
    let media_keys = MediaKeysHandle::spawn(media_tx);
    let mut app = TuiApp::new(paths, settings, ytm, audio, media_keys, tx);

    let mut last_tick = Instant::now();

    loop {
        terminal.draw(|f| app.draw(f))?;

        // Procesamos todos los eventos async y teclas multimedia del SO sin esperar
        while let Ok(ev) = rx.try_recv() {
            app.handle_async(ev);
        }
        while let Ok(mev) = media_rx.try_recv() {
            app.handle_os_media(mev);
        }

        // Poll corto de teclado/mouse (60ms cuando reproduce, 150ms en reposo -> CPU mínima)
        let timeout = if matches!(
            app.player.status(),
            PlaybackStatus::Playing | PlaybackStatus::Buffering
        ) {
            Duration::from_millis(60)
        } else {
            Duration::from_millis(150)
        };

        if event::poll(timeout)? {
            match event::read()? {
                Event::Key(k) => app.handle_key(k),
                Event::Mouse(m) => match m.kind {
                    MouseEventKind::ScrollDown if app.player_view => app.scroll_lyrics(1),
                    MouseEventKind::ScrollUp if app.player_view => app.scroll_lyrics(-1),
                    MouseEventKind::ScrollDown => app.move_selection(1),
                    MouseEventKind::ScrollUp => app.move_selection(-1),
                    _ => {}
                },
                _ => {}
            }
        }

        if last_tick.elapsed() >= Duration::from_millis(200) {
            last_tick = Instant::now();
            app.tick();
        }

        if app.should_quit {
            app.cancel_browser_login();
            app.audio.stop();
            break;
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyCode;
    use ratatui::backend::TestBackend;

    /// Procesa eventos como lo hace `run_tui` hasta que se cumpla `done`.
    async fn pump_until(
        app: &mut TuiApp,
        rx: &mut mpsc::UnboundedReceiver<AsyncEvent>,
        what: &str,
        done: impl Fn(&TuiApp) -> bool,
    ) {
        let started = Instant::now();
        while !done(app) {
            assert!(
                started.elapsed() < Duration::from_secs(40),
                "timeout: {what} // {}",
                app.status_line
            );
            while let Ok(ev) = rx.try_recv() {
                app.handle_async(ev);
            }
            app.tick();
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    fn playing(app: &TuiApp, id: &str) -> bool {
        app.player.queue().current().is_some_and(|t| t.id == id)
            && *app.player.status() == PlaybackStatus::Playing
            && app.player.position() > Duration::ZERO
    }

    /// App completa como invitado y sin volumen, con sus datos en una carpeta temporal.
    fn guest_app(name: &str) -> (TuiApp, mpsc::UnboundedReceiver<AsyncEvent>) {
        let dir = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let paths = AppPaths {
            data_dir: dir.clone(),
            settings_file: dir.join("settings.json"),
        };
        let settings = AppSettings {
            volume: 0.0,
            autoplay_enabled: false,
            cover_in_color: false,
        };
        let ytm = YtmClient::new(&dir).unwrap();
        let audio = AudioEngine::spawn(tokio::runtime::Handle::current(), 0.0).unwrap();
        let (tx, rx) = mpsc::unbounded_channel();
        let (media_tx, _media_rx) = mpsc::unbounded_channel();
        let media_keys = MediaKeysHandle::spawn(media_tx);
        let mut app = TuiApp::new(paths, settings, ytm, audio, media_keys, tx);
        app.screen = Screen::Main;
        (app, rx)
    }

    fn press(app: &mut TuiApp, keys: &str) {
        for c in keys.chars() {
            let code = match c {
                '\n' => KeyCode::Enter,
                '\x1b' => KeyCode::Esc,
                c => KeyCode::Char(c),
            };
            app.handle_key(code.into());
        }
    }

    fn screen_text(app: &mut TuiApp, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|f| app.draw(f)).unwrap();
        let screen = terminal.backend().to_string();
        println!("{screen}");
        screen
    }

    /// Requiere un dispositivo de audio.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore]
    async fn liked_songs_are_marked_in_every_list() {
        let (mut app, _rx) = guest_app("yt_niusic_likes_test");
        let track = |id: &str| Track {
            id: id.into(),
            title: format!("Song {id}"),
            artist: "Artist".into(),
            album: None,
            duration_secs: None,
            cover_url: None,
        };
        app.tab = Tab::Songs;
        app.songs = vec![track("liked"), track("other"), track("removed")];
        // Le quitó el Me gusta mientras la lista se estaba cargando
        app.track_ratings
            .insert("removed".into(), LikeStatus::Indifferent);
        let likes = vec![track("liked"), track("removed")];

        app.handle_async(AsyncEvent::LikesLoaded(Ok(likes.clone())));
        assert!(!screen_text(&mut app, 100, 28).contains('♥'), "guest");

        app.auth_status.has_cookie = true;
        app.handle_async(AsyncEvent::LikesLoaded(Ok(likes)));
        let screen = screen_text(&mut app, 100, 28);
        assert!(screen.contains("♥ Song liked"));
        assert_eq!(screen.matches('♥').count(), 1);

        app.selected_artist = Some(ArtistDetail {
            id: "UC1".into(),
            name: "Artist".into(),
            top_tracks: app.songs.clone(),
            songs_playlist_id: None,
            albums: Vec::new(),
        });
        app.tab = Tab::Artists;
        assert!(screen_text(&mut app, 100, 28).contains("♥ Song liked"));
        app.audio.stop();
    }

    /// Requiere red y un dispositivo de audio.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore]
    async fn live_app_browses_an_artist() {
        let (mut app, mut rx) = guest_app("yt_niusic_live_artist_test");
        press(&mut app, "5/daft punk\n");
        pump_until(&mut app, &mut rx, "artists", |a| !a.artists.is_empty()).await;
        assert_eq!(app.artists[0].name, "Daft Punk");

        press(&mut app, "\n");
        pump_until(&mut app, &mut rx, "artist page", |a| {
            a.visible_artist().is_some()
        })
        .await;
        assert!(screen_text(&mut app, 140, 30).contains("ALL SONGS"));

        // Fila 5: todas las canciones; fila 6: el primer disco
        for row in [5, 6] {
            app.catalog_state.select(Some(row));
            press(&mut app, "\n");
            pump_until(&mut app, &mut rx, "tracks", |a| a.selected_album.is_some()).await;
            assert!(app.catalog_len() > 5);
            press(&mut app, "\x1b");
            assert_eq!(app.catalog_state.selected(), Some(row));
        }

        press(&mut app, "\x1b");
        assert!(app.selected_artist.is_none());
        assert_eq!(app.catalog_len(), app.artists.len());

        press(&mut app, "\n");
        pump_until(&mut app, &mut rx, "artist page", |a| {
            a.visible_artist().is_some()
        })
        .await;
        let first = app.selected_artist.as_ref().unwrap().top_tracks[0]
            .id
            .clone();
        press(&mut app, "\n");
        pump_until(&mut app, &mut rx, "top song", |a| playing(a, &first)).await;

        // La calidad y los atajos básicos se ven también en ventanas chicas
        for (width, height) in [(140, 30), (100, 28), (80, 24), (50, 16)] {
            let screen = screen_text(&mut app, width, height);
            assert!(screen.contains("kbps]"), "{width}x{height}");
            assert!(!screen.contains("BUFFERING"), "{width}x{height}");
            assert!(screen.contains("[q] Quit"), "{width}x{height}");
        }

        // Portada y letra
        press(&mut app, "v");
        pump_until(&mut app, &mut rx, "cover and lyrics", |a| {
            a.now_playing.as_ref().is_some_and(|n| n.is_ready())
        })
        .await;
        for (width, height) in [(140, 30), (80, 24), (45, 16), (20, 6)] {
            let screen = screen_text(&mut app, width, height);
            assert_eq!(screen.contains('▀'), width >= 80, "{width}x{height}");
            assert_eq!(screen.contains("[c] Color"), width >= 80, "{width}x{height}");
        }
        press(&mut app, "jjc");
        assert!(app.settings.cover_in_color);
        assert!(screen_text(&mut app, 80, 24).contains("↑/↓ 3-"));
        press(&mut app, "k\n\x1b");
        assert!(!app.player_view && app.visible_artist().is_some());

        press(&mut app, "?");
        assert!(screen_text(&mut app, 80, 24).contains("Albums / playlists"));
        screen_text(&mut app, 20, 6);
        press(&mut app, "q");
        assert!(!app.should_quit && app.input_mode == InputMode::Normal);
        app.audio.stop();
    }

    /// Requiere red y un dispositivo de audio.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore]
    async fn live_app_skips_broken_tracks_and_changes_song() {
        let (mut app, mut rx) = guest_app("yt_niusic_live_app_test");
        let songs = app.ytm.search_songs("Daft Punk").await.unwrap();

        app.search_input = "previous search".into();
        press(&mut app, "/tool");
        assert_eq!(app.search_input, "tool");
        press(&mut app, "\x1b");

        let broken = Track {
            id: "00000000000".into(),
            title: "Broken".into(),
            ..songs[0].clone()
        };
        let list = vec![broken, songs[0].clone(), songs[1].clone()];
        let effects = app.player.play_list(list, 0, None);
        app.run_effects(effects);
        pump_until(&mut app, &mut rx, "skip broken track", |a| {
            playing(a, &songs[0].id)
        })
        .await;
        assert!(app.status_line.contains("SKIPPED: Broken"));

        app.handle_os_media(OsMediaEvent::Next);
        app.tick();
        assert_eq!(*app.player.status(), PlaybackStatus::Buffering);
        assert!(app.status_line.starts_with("BUFFERING: "));
        pump_until(&mut app, &mut rx, "next track", |a| {
            playing(a, &songs[1].id)
        })
        .await;

        assert!(screen_text(&mut app, 140, 30).contains("PLAYING"));
        assert_eq!(
            app.status_line,
            format!("TRACK: {} — {}", songs[1].title, songs[1].artist)
        );
        app.audio.stop();
    }
}
