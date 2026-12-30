mod premium;

use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, Context, Result};
use rustypipe::cache::CacheStorage;
use rustypipe::client::{ClientType, OauthDeviceCode, RustyPipe, RustyPipeQuery};
use rustypipe::error::{Error as RpError, ExtractionError, UnavailabilityReason};
use rustypipe::model::paginator::{ContinuationEndpoint, Paginator};
use rustypipe::model::traits::FromYtItem;
use rustypipe::model::{
    AlbumItem, AlbumType, AudioCodec, AudioStream, AudioTrackType, MusicAlbum, MusicArtist,
    MusicPlaylist, MusicPlaylistItem, Thumbnail, TrackItem,
};
use serde::Deserialize;
use sha1::{Digest, Sha1};
use stream_download::http::reqwest as sd_reqwest;
use zeroize::Zeroizing;

use self::premium::PremiumState;
use crate::security::{
    filter_minimal_ytm_cookies, secure_delete_file, CookieFilterStats, EncryptedCacheStorage,
};

/// Tope de elementos por lista de biblioteca, para acotar memoria y peticiones.
const MAX_LIBRARY_ITEMS: usize = 5000;
const LIBRARY_PAGING_TIMEOUT: Duration = Duration::from_secs(60);

/// Identificadores de visitante que se prueban por canción (ver `resolve_visionos_stream`).
const MAX_VISITOR_ATTEMPTS: u8 = 5;

/// Canción normalizada de YouTube Music.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Track {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub album: Option<String>,
    pub duration_secs: Option<u32>,
    pub cover_url: Option<String>,
}

/// Resumen de un álbum devuelto por búsqueda o biblioteca.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlbumSummary {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub year: Option<u16>,
    pub album_type: String,
    pub cover_url: Option<String>,
}

/// Detalle completo de un álbum con todas sus pistas.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlbumDetail {
    pub summary: AlbumSummary,
    pub tracks: Vec<Track>,
    pub playlist_id: Option<String>,
}

/// Artista devuelto por la búsqueda.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtistSummary {
    pub id: String,
    pub name: String,
}

/// Página de un artista.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtistDetail {
    pub id: String,
    pub name: String,
    pub top_tracks: Vec<Track>,
    /// Playlist con todas sus canciones.
    pub songs_playlist_id: Option<String>,
    /// Discografía: primero álbumes, luego EP y sencillos, del más nuevo al más viejo.
    pub albums: Vec<AlbumSummary>,
}

/// Letra de una canción, sin tiempos.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lyrics {
    pub body: String,
    /// Quién la provee.
    pub source: String,
}

/// Playlist guardada en la biblioteca.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaylistSummary {
    pub id: String,
    pub title: String,
    pub owner: String,
    pub track_count: Option<u64>,
}

/// Página de recomendaciones de Radio / "A continuación" de Google.
#[derive(Debug, Clone)]
pub struct RadioPage {
    pub tracks: Vec<Track>,
    pub continuation: Option<String>,
    pub visitor_data: Option<String>,
}

/// Stream de audio de alta calidad listo para reproducir.
#[derive(Debug, Clone)]
pub struct ResolvedAudio {
    pub url: String,
    pub user_agent: String,
    pub bitrate_kbps: u32,
    pub codec_label: String,
    pub loudness_db: Option<f32>,
    pub duration_secs: Option<u32>,
    pub content_length: Option<u64>,
}

/// Estado de calificación ("Me gusta" / "No me gusta") de una canción en YouTube Music.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LikeStatus {
    Like,
    Dislike,
    Indifferent,
}

/// Estado local de vinculación de cuenta (sin exponer ningún secreto).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AuthStatus {
    pub has_cookie: bool,
    pub has_oauth: bool,
}

impl AuthStatus {
    pub fn is_personalized(&self) -> bool {
        self.has_cookie
    }
}

/// Información visible del flujo OAuth por código de dispositivo (Google TV).
#[derive(Clone)]
pub struct OAuthSession {
    pub code: Arc<OauthDeviceCode>,
}

impl std::fmt::Debug for OAuthSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OAuthSession")
            .field("verification_url", &self.code.verification_url)
            .finish_non_exhaustive()
    }
}

/// Cliente principal para YouTube Music.
///
/// Privacidad:
/// - Almacenamiento cifrado con Windows DPAPI (`EncryptedCacheStorage`, vinculado a tu usuario de Windows).
/// - Desactiva reportes en disco (`.no_reporter()`).
/// - Filtra cookies para conservar únicamente las estrictamente necesarias para `music.youtube.com`.
/// - Nunca imprime cookies ni tokens en logs.
#[derive(Clone)]
pub struct YtmClient {
    rp: RustyPipe,
    storage: EncryptedCacheStorage,
    /// Último identificador de visitante con el que YouTube entregó un stream completo.
    working_visitor: Arc<Mutex<Option<String>>>,
    premium: Arc<PremiumState>,
}

impl YtmClient {
    pub fn new(storage_dir: &Path) -> Result<Self> {
        let storage = EncryptedCacheStorage::new(storage_dir);
        let rp = RustyPipe::builder()
            .storage_dir(storage_dir)
            .storage(Box::new(storage.clone()))
            .no_reporter()
            .timezone_local()
            .build()
            .context("No se pudo inicializar el cliente de YouTube Music")?;

        Ok(Self {
            rp,
            storage,
            working_visitor: Arc::default(),
            premium: Arc::default(),
        })
    }

    /// Devuelve el estado de autenticación local sin consultar la red.
    pub fn auth_status(&self) -> AuthStatus {
        let q = self.rp.query();
        AuthStatus {
            has_cookie: q.auth_enabled(ClientType::DesktopMusic),
            has_oauth: q.auth_enabled(ClientType::Tv),
        }
    }

    /// Importa cookies desde un archivo `cookies.txt` (formato Netscape) o texto plano de cabecera `Cookie`.
    /// Si `delete_after_import` es `true`, sobrescribe con ceros y elimina el archivo original al validar la sesión.
    pub async fn login_with_cookie_file(
        &self,
        path: &Path,
        delete_after_import: bool,
    ) -> Result<CookieFilterStats> {
        let content = Zeroizing::new(
            tokio::fs::read_to_string(path)
                .await
                .context("No se pudo leer el archivo de cookies seleccionado")?,
        );
        let stats = self.login_with_cookie_input(&content).await?;
        if delete_after_import {
            let _ = secure_delete_file(path);
        }
        Ok(stats)
    }

    /// Configura la sesión con cookies pegadas o leídas de archivo, filtrando primero a mínimo privilegio.
    pub async fn login_with_cookie_input(&self, raw: &str) -> Result<CookieFilterStats> {
        if raw.trim().is_empty() {
            return Err(anyhow!("El contenido de cookies está vacío"));
        }

        let (filtered, stats) = filter_minimal_ytm_cookies(raw);
        if stats.kept == 0 {
            return Err(anyhow!(
                "No se encontraron cookies válidas de YouTube Music (asegúrate de exportar/copiar desde music.youtube.com con sesión iniciada)"
            ));
        }

        let res = if stats.is_netscape {
            self.rp.user_auth_set_cookie_txt(&filtered).await
        } else {
            self.rp.user_auth_set_cookie(filtered.as_str()).await
        };

        res.map_err(|e| {
            anyhow!(
                "No se pudo validar la sesión con esas cookies (asegúrate de haber iniciado sesión en music.youtube.com): {e}"
            )
        })?;

        self.premium.reset();
        Ok(stats)
    }

    /// Verifica si las cookies guardadas siguen siendo válidas en Google.
    pub async fn verify_cookie_session(&self) -> Result<()> {
        self.rp
            .user_auth_check_cookie()
            .await
            .map_err(|e| anyhow!("La sesión de cookies expiró o no es válida: {e}"))
    }

    /// Elimina las cookies guardadas localmente.
    pub async fn logout_cookie(&self) -> Result<()> {
        let _ = self.rp.user_auth_remove_cookie().await;
        Ok(())
    }

    /// Inicia login OAuth por código de dispositivo (útil para reproducción autenticada sin cookies).
    pub async fn start_oauth(&self) -> Result<OAuthSession> {
        let code = self
            .rp
            .user_auth_get_code()
            .await
            .context("No se pudo solicitar el código de dispositivo OAuth a Google")?;
        Ok(OAuthSession {
            code: Arc::new(code),
        })
    }

    /// Comprueba si el usuario completó la autorización OAuth en google.com/device.
    pub async fn poll_oauth(&self, session: &OAuthSession) -> Result<bool> {
        self.rp
            .user_auth_login(&session.code)
            .await
            .map_err(|e| anyhow!("Error al comprobar autorización OAuth: {e}"))
    }

    /// Revoca y elimina el token OAuth local.
    pub async fn logout_oauth(&self) -> Result<()> {
        let _ = self.rp.user_auth_logout().await;
        Ok(())
    }

    /// Cierra completamente la sesión local (cookies y OAuth TV) eliminando los secretos del almacenamiento DPAPI.
    pub async fn logout_all(&self) -> Result<()> {
        let _ = self.rp.user_auth_remove_cookie().await;
        let _ = self.rp.user_auth_logout().await;
        Ok(())
    }

    /// Inicia sesión interactivamente abriendo la página oficial de Google en una ventana aislada
    /// del navegador instalado, captura la sesión de YouTube Music y la guarda cifrada con Windows DPAPI.
    pub async fn login_with_browser<F>(
        &self,
        data_dir: &Path,
        cancel_rx: tokio::sync::oneshot::Receiver<()>,
        on_status: F,
    ) -> Result<CookieFilterStats>
    where
        F: FnMut(String),
    {
        let client = self.clone();
        crate::browser_auth::login_via_isolated_browser(
            data_dir,
            cancel_rx,
            on_status,
            move |cookie_header| {
                let c = client.clone();
                async move {
                    let raw = Zeroizing::new(cookie_header);
                    c.login_with_cookie_input(&raw).await
                }
            },
        )
        .await
    }

    /// Construye un query autenticado si hay cookies de cuenta disponibles.
    fn music_query(&self) -> RustyPipeQuery {
        let q = self.rp.query();
        if q.auth_enabled(ClientType::DesktopMusic) {
            q.authenticated()
        } else {
            q
        }
    }

    /// Busca canciones en YouTube Music.
    pub async fn search_songs(&self, query: &str) -> Result<Vec<Track>> {
        let q = query.trim();
        if q.is_empty() {
            return Ok(Vec::new());
        }
        let res = self
            .music_query()
            .music_search_tracks(q)
            .await
            .context("Error al buscar canciones en YouTube Music")?;

        Ok(res.items.items.into_iter().map(map_track).collect())
    }

    /// Busca álbumes en YouTube Music.
    pub async fn search_albums(&self, query: &str) -> Result<Vec<AlbumSummary>> {
        let q = query.trim();
        if q.is_empty() {
            return Ok(Vec::new());
        }
        let res = self
            .music_query()
            .music_search_albums(q)
            .await
            .context("Error al buscar álbumes en YouTube Music")?;

        Ok(res.items.items.into_iter().map(map_album_item).collect())
    }

    /// Busca artistas en YouTube Music.
    pub async fn search_artists(&self, query: &str) -> Result<Vec<ArtistSummary>> {
        let q = query.trim();
        if q.is_empty() {
            return Ok(Vec::new());
        }
        let res = self
            .music_query()
            .music_search_artists(q)
            .await
            .context("Error al buscar artistas en YouTube Music")?;

        let artists = res.items.items.into_iter();
        Ok(artists
            .map(|a| ArtistSummary {
                id: a.id,
                name: a.name,
            })
            .collect())
    }

    /// Obtiene las canciones más escuchadas y la discografía completa de un artista.
    pub async fn get_artist(&self, artist_id: &str) -> Result<ArtistDetail> {
        let artist = self
            .music_query()
            .music_artist(artist_id, true)
            .await
            .context("Error al cargar el artista de YouTube Music")?;

        Ok(map_artist_detail(artist))
    }

    /// Obtiene el detalle completo y todas las canciones de un álbum.
    pub async fn get_album(&self, album_id: &str) -> Result<AlbumDetail> {
        let album = self
            .music_query()
            .music_album(album_id)
            .await
            .context("Error al cargar el álbum de YouTube Music")?;

        Ok(map_album_detail(album))
    }

    /// Obtiene todas las canciones con "Me gusta" de la cuenta vinculada (requiere cookies).
    pub async fn get_liked_tracks(&self) -> Result<Vec<Track>> {
        let query = self.rp.query().authenticated();
        let mut playlist = query
            .music_liked_tracks()
            .await
            .context("No se pudieron cargar tus canciones con Me gusta (requiere sesión con cookies)")?;
        load_remaining_pages(&mut playlist.tracks, &query).await;

        Ok(playlist.tracks.items.into_iter().map(map_track).collect())
    }

    /// Obtiene el historial reciente de YouTube Music de la cuenta vinculada (requiere cookies).
    pub async fn get_history(&self) -> Result<Vec<Track>> {
        let page = self
            .rp
            .query()
            .music_history()
            .await
            .context("No se pudo cargar tu historial de YouTube Music (requiere sesión con cookies)")?;

        Ok(page.items.into_iter().map(|h| map_track(h.item)).collect())
    }

    /// Obtiene álbumes guardados de la cuenta vinculada (requiere cookies).
    pub async fn get_saved_albums(&self) -> Result<Vec<AlbumSummary>> {
        let query = self.rp.query().authenticated();
        let mut page = query
            .music_saved_albums()
            .await
            .context("No se pudieron cargar tus álbumes guardados (requiere sesión con cookies)")?;
        load_remaining_pages(&mut page, &query).await;

        Ok(page.items.into_iter().map(map_album_item).collect())
    }

    /// Obtiene las playlists guardadas de la cuenta vinculada (requiere cookies).
    pub async fn get_saved_playlists(&self) -> Result<Vec<PlaylistSummary>> {
        let query = self.rp.query().authenticated();
        let mut page = query
            .music_saved_playlists()
            .await
            .context("No se pudieron cargar tus playlists (requiere sesión con cookies)")?;
        load_remaining_pages(&mut page, &query).await;

        Ok(page.items.into_iter().map(map_playlist_item).collect())
    }

    /// Obtiene una playlist con todas sus canciones.
    pub async fn get_playlist(&self, playlist_id: &str) -> Result<AlbumDetail> {
        let query = self.music_query();
        let mut playlist = query
            .music_playlist(playlist_id)
            .await
            .context("Error al cargar la playlist de YouTube Music")?;
        load_remaining_pages(&mut playlist.tracks, &query).await;

        Ok(map_playlist_detail(playlist))
    }

    /// Genera la cola de recomendaciones automáticas de Google ("Radio / A continuación")
    /// a partir de una canción (`RDAMVM<video_id>`).
    /// Si la cuenta está vinculada, las recomendaciones son personalizadas por Google.
    pub async fn get_radio_for_track(&self, video_id: &str) -> Result<RadioPage> {
        let page = self
            .music_query()
            .music_radio_track(video_id)
            .await
            .context("Error al obtener recomendaciones de Radio de Google")?;

        Ok(RadioPage {
            tracks: page.items.into_iter().map(map_track).collect(),
            continuation: page.ctoken,
            visitor_data: page.visitor_data,
        })
    }

    /// Genera la radio de Google a partir de una playlist/álbum (`RDAMPL<playlist_id>`).
    pub async fn get_radio_for_playlist(&self, playlist_id: &str) -> Result<RadioPage> {
        let page = self
            .music_query()
            .music_radio_playlist(playlist_id)
            .await
            .context("Error al obtener radio del álbum en YouTube Music")?;

        Ok(RadioPage {
            tracks: page.items.into_iter().map(map_track).collect(),
            continuation: page.ctoken,
            visitor_data: page.visitor_data,
        })
    }

    /// Carga la siguiente página de recomendaciones de Radio usando el token de continuación.
    pub async fn get_radio_continuation(
        &self,
        ctoken: &str,
        visitor_data: Option<&str>,
    ) -> Result<RadioPage> {
        let page = self
            .music_query()
            .continuation::<TrackItem, _>(ctoken, ContinuationEndpoint::MusicNext, visitor_data)
            .await
            .context("Error al cargar más recomendaciones de Radio")?;

        Ok(RadioPage {
            tracks: page.items.into_iter().map(map_track).collect(),
            continuation: page.ctoken,
            visitor_data: page.visitor_data,
        })
    }

    /// Resuelve la URL del stream de audio de mayor calidad compatible con decodificación nativa (M4A/AAC).
    ///
    /// Prioriza clientes de alta fiabilidad sin corte de 1 MB (primero `VISIONOS` nativo y luego respaldos
    /// de RustyPipe), verificando tanto el inicio del stream como un bloque posterior a 1 MB antes de reproducir.
    ///
    /// Con una cuenta Premium usa el stream de 256 kbps; lo demás queda como respaldo.
    pub async fn resolve_audio_stream(&self, video_id: &str) -> Result<ResolvedAudio> {
        // 1) Cliente nativo VISIONOS: entrega streams AAC/M4A directos completos sin corte 403 al 1 MB (~50s).
        //    Se resuelve a la vez que el Premium para que buscarlo no demore a quien no lo tiene.
        let client = self.clone();
        let id = video_id.to_string();
        let standard = tokio::spawn(async move { client.resolve_visionos_stream(&id).await });
        if let Some(premium) = self.premium_stream(video_id).await {
            standard.abort();
            return Ok(premium);
        }
        let main_err = match standard.await? {
            Ok(resolved) => return Ok(resolved),
            Err(e) => e,
        };
        tracing::debug!("VISIONOS falló para {video_id}: {main_err:#}");

        let status = self.auth_status();

        // 2) Respaldos de RustyPipe si VISIONOS no estuviera disponible para alguna pista específica.
        //    iOS va primero porque no necesita descifrar el reproductor web, que tarda y puede fallar.
        let mut attempts: Vec<(ClientType, bool)> = vec![(ClientType::Ios, false)];
        if status.has_oauth {
            attempts.push((ClientType::Tv, true));
        }
        attempts.push((ClientType::Android, false));
        attempts.push((ClientType::Tv, false));
        if status.has_cookie {
            attempts.push((ClientType::Desktop, true));
        }
        attempts.push((ClientType::Desktop, false));

        for (client_type, use_auth) in attempts {
            match self
                .stream_from_client(video_id, client_type, use_auth)
                .await
            {
                Ok(resolved) => return Ok(resolved),
                Err(e) if is_gone(&e) => {
                    return Err(e.context("La canción ya no está disponible en YouTube Music"));
                }
                Err(e) => {
                    tracing::debug!("Respaldo {client_type:?} falló para {video_id}: {e:#}");
                }
            }
        }

        // 3) Respaldo opcional silencioso si yt-dlp está instalado en el sistema
        if let Ok(fallback) = resolve_via_ytdlp_fallback(video_id).await {
            return Ok(fallback);
        }

        Err(main_err.context("No se pudo obtener un stream reproducible"))
    }

    /// Resuelve el stream vía `VISIONOS`, cambiando de identificador de visitante si hace falta.
    ///
    /// Con algunos identificadores YouTube responde 403 a partir del primer MB, siempre y para cualquier
    /// cliente. Se prueba con otros nuevos y se conserva el que funciona para las siguientes canciones.
    async fn resolve_visionos_stream(&self, video_id: &str) -> Result<ResolvedAudio> {
        let remembered = self.lock_working_visitor().clone();
        let mut visitor = match remembered {
            Some(v) => Some(v),
            None => self.rp.query().get_visitor_data(false).await.ok(),
        };

        for attempt in 1..=MAX_VISITOR_ATTEMPTS {
            let stream = resolve_via_visionos(video_id, visitor.as_deref()).await?;
            if probe_stream_url(&stream.url, &stream.user_agent, stream.content_length).await {
                *self.lock_working_visitor() = visitor;
                return Ok(stream);
            }
            tracing::debug!("Stream cortado para {video_id} (visitante {attempt})");
            if attempt < MAX_VISITOR_ATTEMPTS {
                visitor = self.rp.query().get_visitor_data(true).await.ok();
            }
        }
        *self.lock_working_visitor() = None;
        Err(anyhow!("stream rechazado en verificación Range (>1MB)"))
    }

    fn lock_working_visitor(&self) -> std::sync::MutexGuard<'_, Option<String>> {
        self.working_visitor
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Obtiene de un cliente concreto el mejor stream AAC y comprueba que se descarga.
    async fn stream_from_client(
        &self,
        video_id: &str,
        client_type: ClientType,
        use_auth: bool,
    ) -> Result<ResolvedAudio> {
        let query = if use_auth {
            self.rp.query().authenticated()
        } else {
            self.rp.query().unauthenticated()
        };
        let player = query.player_from_client(video_id, client_type).await?;

        let best = select_best_compatible_audio(&player.audio_streams)
            .ok_or_else(|| anyhow!("sin streams M4A/AAC compatibles"))?;

        let user_agent = query.user_agent(player.client_type).into_owned();
        let content_length = (best.size > 0).then_some(best.size);
        if !probe_stream_url(&best.url, &user_agent, content_length).await {
            return Err(anyhow!("el servidor rechazó el stream (403/corte >1MB)"));
        }

        let bitrate_kbps = best.bitrate / 1000;
        Ok(ResolvedAudio {
            url: best.url.clone(),
            user_agent,
            bitrate_kbps,
            codec_label: format!("AAC {bitrate_kbps} kbps"),
            loudness_db: best.loudness_db,
            duration_secs: best
                .duration_ms
                .map(|ms| ms / 1000)
                .or((player.details.duration > 0).then_some(player.details.duration)),
            content_length,
        })
    }

    /// Obtiene la letra de una canción, o `None` si YouTube Music no la tiene.
    pub async fn get_lyrics(&self, video_id: &str) -> Result<Option<Lyrics>> {
        let query = self.rp.query();
        let details = query
            .music_details(video_id)
            .await
            .context("Error al consultar la canción en YouTube Music")?;
        let Some(lyrics_id) = details.lyrics_id else {
            return Ok(None);
        };
        match query.music_lyrics(&lyrics_id).await {
            Ok(lyrics) => Ok(Some(Lyrics {
                body: lyrics.body,
                source: lyrics.footer,
            })),
            Err(RpError::Extraction(ExtractionError::NotFound { .. })) => Ok(None),
            Err(e) => Err(e).context("Error al cargar la letra"),
        }
    }

    /// Consulta en YouTube Music si la canción actual tiene Me gusta, No me gusta o ninguno.
    /// Devuelve `Ok(None)` si la respuesta no incluye el estado de calificación.
    pub async fn get_track_like_status(&self, video_id: &str) -> Result<Option<LikeStatus>> {
        let mut fields = serde_json::Map::new();
        fields.insert("videoId".into(), serde_json::Value::String(video_id.to_string()));
        fields.insert(
            "enablePersistentPlaylistPanel".into(),
            serde_json::Value::Bool(true),
        );
        fields.insert("isAudioOnly".into(), serde_json::Value::Bool(true));

        let json = self.ytm_authed_post("next", fields).await?;
        Ok(extract_like_status_from_next(&json, video_id))
    }

    /// Envía calificación Like, Dislike o Indifferent (quitar voto) a YouTube Music.
    pub async fn rate_track(&self, video_id: &str, status: LikeStatus) -> Result<()> {
        let endpoint = match status {
            LikeStatus::Like => "like/like",
            LikeStatus::Dislike => "like/dislike",
            LikeStatus::Indifferent => "like/removelike",
        };
        let mut fields = serde_json::Map::new();
        fields.insert(
            "target".into(),
            serde_json::json!({ "videoId": video_id }),
        );
        self.ytm_authed_post(endpoint, fields).await?;
        Ok(())
    }

    /// Registra la reproducción de una canción en el historial oficial de YouTube Music
    /// enviando el ping autenticado a `playbackTracking.videostatsPlaybackUrl`.
    pub async fn record_playback_history(&self, video_id: &str) -> Result<()> {
        let mut fields = serde_json::Map::new();
        fields.insert("videoId".into(), serde_json::Value::String(video_id.to_string()));
        let json = self.ytm_authed_post("player", fields).await?;

        let base_url = json
            .pointer("/playbackTracking/videostatsPlaybackUrl/baseUrl")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("YouTube Music no devolvió videostatsPlaybackUrl"))?;

        let cpn = generate_cpn();
        let tracking_url = build_playback_tracking_url(base_url, &cpn);
        let (auth, sapisidhash) = self.load_stored_auth()?;

        let mut req = crate::http::client()
            .get(&tracking_url)
            .timeout(API_TIMEOUT)
            .header(sd_reqwest::header::USER_AGENT, YTM_UA)
            .header(sd_reqwest::header::ORIGIN, YTM_ORIGIN)
            .header(sd_reqwest::header::REFERER, format!("{YTM_ORIGIN}/"))
            .header(sd_reqwest::header::AUTHORIZATION, sapisidhash)
            .header(sd_reqwest::header::COOKIE, &auth.cookie)
            .header(
                "X-Goog-AuthUser",
                auth.session_index.as_deref().unwrap_or("0"),
            );

        if let Some(page_id) = auth.channel_syncid.as_deref() {
            req = req.header("X-Goog-PageId", page_id);
        }

        let resp = req
            .send()
            .await
            .map_err(crate::http::redact)
            .context("Error de red al sincronizar historial con YouTube Music")?;

        if !resp.status().is_success() {
            return Err(anyhow!(
                "YouTube Music rechazó el registro de historial ({})",
                resp.status()
            ));
        }

        Ok(())
    }

    fn load_stored_auth(&self) -> Result<(StoredAuthCookie, String)> {
        let raw_json = Zeroizing::new(
            self.storage
                .read()
                .ok_or_else(|| anyhow!("No hay sesión de Google guardada (requiere cookies)"))?,
        );
        let parsed: StoredCacheSubset = serde_json::from_str(&raw_json)
            .context("No se pudo leer la sesión cifrada local")?;
        let auth = parsed
            .auth_cookie
            .ok_or_else(|| anyhow!("Inicia sesión con Google para usar esta función"))?;

        let sapisidhash = build_sapisidhash(&auth.cookie, YTM_ORIGIN)
            .ok_or_else(|| anyhow!("Falta cookie SAPISID para firmar la petición a YouTube Music"))?;

        Ok((auth, sapisidhash))
    }

    async fn ytm_authed_post(
        &self,
        endpoint: &str,
        extra_fields: serde_json::Map<String, serde_json::Value>,
    ) -> Result<serde_json::Value> {
        let (auth, sapisidhash) = self.load_stored_auth()?;

        let mut body = serde_json::Map::new();
        body.insert(
            "context".into(),
            serde_json::json!({
                "client": {
                    "clientName": "WEB_REMIX",
                    "clientVersion": YTM_WEB_REMIX_VER,
                    "hl": "en",
                    "gl": "US"
                }
            }),
        );
        for (k, v) in extra_fields {
            body.insert(k, v);
        }

        let url = format!("{YTM_ORIGIN}/youtubei/v1/{endpoint}?prettyPrint=false");
        let mut req = crate::http::client()
            .post(url)
            .timeout(API_TIMEOUT)
            .header(sd_reqwest::header::USER_AGENT, YTM_UA)
            .header(sd_reqwest::header::ORIGIN, YTM_ORIGIN)
            .header(sd_reqwest::header::REFERER, YTM_ORIGIN)
            .header(sd_reqwest::header::CONTENT_TYPE, "application/json")
            .header("X-YouTube-Client-Name", "67")
            .header("X-YouTube-Client-Version", YTM_WEB_REMIX_VER)
            .header(sd_reqwest::header::AUTHORIZATION, sapisidhash)
            .header(sd_reqwest::header::COOKIE, &auth.cookie)
            .header("X-Goog-AuthUser", auth.session_index.as_deref().unwrap_or("0"))
            .body(serde_json::Value::Object(body).to_string());

        if let Some(page_id) = auth.channel_syncid.as_deref() {
            req = req.header("X-Goog-PageId", page_id);
        }

        let resp = req
            .send()
            .await
            .context("Error de red al comunicarse con YouTube Music")?;
        let status = resp.status();
        let text = resp
            .text()
            .await
            .context("Error leyendo respuesta de YouTube Music")?;

        if !status.is_success() {
            return Err(anyhow!(
                "YouTube Music rechazó la petición ({status}): {}",
                text.chars().take(160).collect::<String>()
            ));
        }

        serde_json::from_str(&text).context("Respuesta JSON inválida de YouTube Music")
    }
}

const API_TIMEOUT: Duration = Duration::from_secs(12);
const YTM_ORIGIN: &str = "https://music.youtube.com";
const YTM_WEB_REMIX_VER: &str = "1.20241216.01.00";
const YTM_UA: &str = "Mozilla/5.0 (X11; Linux x86_64; rv:128.0) Gecko/20100101 Firefox/128.0";

fn generate_cpn() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789-_";
    static COUNTER: AtomicU64 = AtomicU64::new(1);

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x9e37_79b9_7f4a_7c15);
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut state = nanos ^ seq.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    if state == 0 {
        state = 0x2545_f491_4f6c_dd1d;
    }

    let mut out = String::with_capacity(16);
    for _ in 0..16 {
        state ^= state >> 12;
        state ^= state << 25;
        state ^= state >> 27;
        let idx = (state.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 58) as usize;
        out.push(ALPHABET[idx & 63] as char);
    }
    out
}

fn build_playback_tracking_url(base_url: &str, cpn: &str) -> String {
    let rewritten = base_url
        .replacen("https://s.youtube.com/", "https://music.youtube.com/", 1)
        .replacen("http://s.youtube.com/", "https://music.youtube.com/", 1);
    let sep = if rewritten.contains('?') { '&' } else { '?' };
    format!("{rewritten}{sep}ver=2&c=WEB_REMIX&cver={YTM_WEB_REMIX_VER}&cpn={cpn}")
}

#[derive(Deserialize)]
struct StoredCacheSubset {
    auth_cookie: Option<StoredAuthCookie>,
}

#[derive(Deserialize)]
struct StoredAuthCookie {
    cookie: String,
    #[serde(alias = "account_syncid")]
    channel_syncid: Option<String>,
    session_index: Option<String>,
}

fn build_sapisidhash(cookie: &str, origin: &str) -> Option<String> {
    let unix_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_secs();
    build_sapisidhash_at(cookie, origin, unix_secs)
}

fn build_sapisidhash_at(cookie: &str, origin: &str, unix_secs: u64) -> Option<String> {
    let sapisid = cookie
        .split(';')
        .find_map(|part| part.trim().strip_prefix("SAPISID="))
        .or_else(|| {
            cookie
                .split(';')
                .find_map(|part| part.trim().strip_prefix("__Secure-3PAPISID="))
        })?
        .trim();

    if sapisid.is_empty() {
        return None;
    }

    let mut hasher = Sha1::new();
    hasher.update(unix_secs.to_string().as_bytes());
    hasher.update(b" ");
    hasher.update(sapisid.as_bytes());
    hasher.update(b" ");
    hasher.update(origin.as_bytes());
    let digest = hasher.finalize();

    let mut hex = String::with_capacity(digest.len() * 2);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{b:02x}");
    }
    Some(format!("SAPISIDHASH {unix_secs}_{hex}"))
}

fn parse_like_str(s: &str) -> Option<LikeStatus> {
    match s {
        "LIKE" => Some(LikeStatus::Like),
        "DISLIKE" => Some(LikeStatus::Dislike),
        "INDIFFERENT" => Some(LikeStatus::Indifferent),
        _ => None,
    }
}

fn extract_like_status_from_next(json: &serde_json::Value, video_id: &str) -> Option<LikeStatus> {
    fn walk_legacy(val: &serde_json::Value, target_vid: Option<&str>) -> Option<LikeStatus> {
        match val {
            serde_json::Value::Object(map) => {
                if let Some(renderer) = map.get("likeButtonRenderer").and_then(|v| v.as_object()) {
                    let status = renderer
                        .get("likeStatus")
                        .and_then(|v| v.as_str())
                        .and_then(parse_like_str);
                    if let Some(st) = status {
                        match target_vid {
                            Some(vid) => {
                                let matches_target = renderer
                                    .get("target")
                                    .and_then(|t| t.get("videoId"))
                                    .and_then(|v| v.as_str())
                                    == Some(vid);
                                if matches_target {
                                    return Some(st);
                                }
                            }
                            None => return Some(st),
                        }
                    }
                }
                for child in map.values() {
                    if let Some(found) = walk_legacy(child, target_vid) {
                        return Some(found);
                    }
                }
                None
            }
            serde_json::Value::Array(arr) => {
                for item in arr {
                    if let Some(found) = walk_legacy(item, target_vid) {
                        return Some(found);
                    }
                }
                None
            }
            _ => None,
        }
    }

    fn walk_view_model(val: &serde_json::Value) -> Option<LikeStatus> {
        match val {
            serde_json::Value::Object(map) => {
                if let Some(vm) = map.get("likeButtonViewModel")
                    && let Some(st) = vm
                        .pointer("/likeStatusEntity/likeStatus")
                        .or_else(|| vm.pointer("/likeButtonViewModel/likeStatusEntity/likeStatus"))
                        .and_then(|v| v.as_str())
                        .and_then(parse_like_str)
                    {
                        return Some(st);
                    }
                for child in map.values() {
                    if let Some(found) = walk_view_model(child) {
                        return Some(found);
                    }
                }
                None
            }
            serde_json::Value::Array(arr) => {
                for item in arr {
                    if let Some(found) = walk_view_model(item) {
                        return Some(found);
                    }
                }
                None
            }
            _ => None,
        }
    }

    fn extract_from_framework_updates(json: &serde_json::Value) -> Option<LikeStatus> {
        let mutations = json
            .pointer("/frameworkUpdates/entityBatchUpdate/mutations")
            .and_then(|v| v.as_array())?;
        for m in mutations {
            if let Some(st) = m
                .pointer("/payload/likeStatusEntity/likeStatus")
                .and_then(|v| v.as_str())
                .and_then(parse_like_str)
            {
                return Some(st);
            }
        }
        None
    }

    fn walk_like_status_entity(val: &serde_json::Value) -> Option<LikeStatus> {
        match val {
            serde_json::Value::Object(map) => {
                if let Some(st) = map
                    .get("likeStatusEntity")
                    .and_then(|e| e.get("likeStatus"))
                    .and_then(|v| v.as_str())
                    .and_then(parse_like_str)
                {
                    return Some(st);
                }
                for child in map.values() {
                    if let Some(found) = walk_like_status_entity(child) {
                        return Some(found);
                    }
                }
                None
            }
            serde_json::Value::Array(arr) => {
                for item in arr {
                    if let Some(found) = walk_like_status_entity(item) {
                        return Some(found);
                    }
                }
                None
            }
            _ => None,
        }
    }

    walk_legacy(json, Some(video_id))
        .or_else(|| walk_view_model(json))
        .or_else(|| extract_from_framework_updates(json))
        .or_else(|| walk_like_status_entity(json))
        .or_else(|| walk_legacy(json, None))
}

/// `true` si la canción fue borrada o es privada: ningún otro cliente podrá reproducirla.
fn is_gone(err: &anyhow::Error) -> bool {
    matches!(
        err.downcast_ref::<RpError>(),
        Some(RpError::Extraction(ExtractionError::Unavailable {
            reason: UnavailabilityReason::Deleted | UnavailabilityReason::Private,
            ..
        }))
    )
}

/// Selecciona el stream de audio no-DRM compatible con Symphonia/Rodio de mayor bitrate.
fn select_best_compatible_audio(streams: &[AudioStream]) -> Option<&AudioStream> {
    let mut candidates: Vec<&AudioStream> = streams
        .iter()
        .filter(|s| s.drm_track_type.is_none())
        .filter(|s| s.codec == AudioCodec::Mp4a)
        .collect();

    if candidates.is_empty() {
        return None;
    }

    // Preferimos pista original/por defecto y, dentro de ellas, el mayor bitrate disponible
    // (p. ej. itag 141 256kbps AAC Premium > itag 140 128kbps AAC).
    candidates.sort_by_key(|s| {
        let track_priority: u8 = match &s.track {
            None => 3,
            Some(t) if t.track_type == Some(AudioTrackType::Original) => 3,
            Some(t) if t.is_default => 2,
            Some(_) => 1,
        };
        (track_priority, s.bitrate, s.average_bitrate)
    });

    candidates.pop()
}

/// Resuelve el stream de audio AAC/M4A completo vía cliente InnerTube `VISIONOS` (sin corte 403 al 1 MB).
async fn resolve_via_visionos(video_id: &str, visitor_data: Option<&str>) -> Result<ResolvedAudio> {
    const VISIONOS_UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 15_7_3) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15";
    const VISIONOS_VER: &str = "1.02";

    let mut client_ctx = serde_json::json!({
        "clientName": "VISIONOS",
        "clientVersion": VISIONOS_VER,
        "deviceMake": "Apple",
        "deviceModel": "RealityDevice17,1",
        "osName": "visionOS",
        "osVersion": "26.5.23O471",
        "hl": "en",
        "gl": "US"
    });
    if let Some(vd) = visitor_data.filter(|s| !s.is_empty()) {
        client_ctx["visitorData"] = serde_json::Value::String(vd.to_string());
    }

    let payload = serde_json::json!({
        "context": { "client": client_ctx },
        "videoId": video_id,
        "contentCheckOk": true,
        "racyCheckOk": true
    });

    let mut req = crate::http::client()
        .post("https://www.youtube.com/youtubei/v1/player?prettyPrint=false")
        .timeout(API_TIMEOUT)
        .header(sd_reqwest::header::USER_AGENT, VISIONOS_UA)
        .header("X-YouTube-Client-Name", "101")
        .header("X-YouTube-Client-Version", VISIONOS_VER)
        .header(sd_reqwest::header::CONTENT_TYPE, "application/json")
        .body(payload.to_string());
    if let Some(vd) = visitor_data.filter(|s| !s.is_empty()) {
        req = req.header("X-Goog-Visitor-Id", vd);
    }

    let resp = req
        .send()
        .await
        .context("Error consultando player VISIONOS")?;
    if !resp.status().is_success() {
        return Err(anyhow!("VISIONOS HTTP {}", resp.status()));
    }

    let text = resp
        .text()
        .await
        .context("Error leyendo respuesta VISIONOS")?;
    let json: serde_json::Value =
        serde_json::from_str(&text).context("JSON inválido de VISIONOS")?;

    if json["playabilityStatus"]["status"].as_str() != Some("OK") {
        let reason = json["playabilityStatus"]["reason"]
            .as_str()
            .unwrap_or("UNPLAYABLE");
        return Err(anyhow!("VISIONOS no reproducible: {reason}"));
    }

    let best = best_aac_format(&json, |f| f["url"].as_str().is_some_and(|u| !u.is_empty()))
        .ok_or_else(|| anyhow!("VISIONOS sin stream AAC/M4A compatible"))?;
    let url = best["url"].as_str().unwrap_or_default().to_string();
    Ok(resolved_from_format(&json, best, url, VISIONOS_UA))
}

/// Mejor formato AAC sin DRM de una respuesta `player`, entre los que cumplen `usable`.
fn best_aac_format(
    json: &serde_json::Value,
    usable: impl Fn(&serde_json::Value) -> bool,
) -> Option<&serde_json::Value> {
    json["streamingData"]["adaptiveFormats"]
        .as_array()?
        .iter()
        .filter(|f| {
            let mime = f["mimeType"].as_str().unwrap_or("");
            let is_mp4_audio = mime.starts_with("audio/mp4") && mime.contains("mp4a");
            is_mp4_audio && !f["drmFamilies"].is_array() && usable(f)
        })
        .max_by_key(|f| {
            let track_prio: u8 = match f.get("audioTrack") {
                None => 3,
                Some(t)
                    if t["displayName"]
                        .as_str()
                        .is_some_and(|d| d.to_ascii_lowercase().contains("original")) =>
                {
                    3
                }
                Some(t) if t["audioIsDefault"].as_bool().unwrap_or(false) => 2,
                Some(_) => 1,
            };
            let br = f["bitrate"].as_u64().unwrap_or(0);
            let avg = f["averageBitrate"].as_u64().unwrap_or(0);
            (track_prio, br, avg)
        })
}

fn resolved_from_format(
    json: &serde_json::Value,
    format: &serde_json::Value,
    url: String,
    user_agent: &str,
) -> ResolvedAudio {
    let number = |v: &serde_json::Value| v.as_str().and_then(|s| s.parse::<u64>().ok());
    let bitrate_kbps = format["bitrate"].as_u64().unwrap_or(128_000) as u32 / 1000;
    ResolvedAudio {
        url,
        user_agent: user_agent.to_string(),
        bitrate_kbps,
        codec_label: format!("AAC {bitrate_kbps} kbps"),
        loudness_db: format["loudnessDb"]
            .as_f64()
            .or_else(|| json["playerConfig"]["audioConfig"]["loudnessDb"].as_f64())
            .map(|v| v as f32),
        duration_secs: number(&format["approxDurationMs"])
            .map(|ms| (ms / 1000) as u32)
            .or_else(|| number(&json["videoDetails"]["lengthSeconds"]).map(|s| s as u32)),
        content_length: number(&format["contentLength"]).filter(|&n| n > 0),
    }
}

/// Comprueba con peticiones `Range` que Google entrega audio real tanto al inicio (`0..64KB`)
/// como más allá del umbral de 1 MiB (`>1.05MB`) para descartar streams que se cortan con 403 a los ~50s.
async fn probe_stream_url(url: &str, user_agent: &str, content_length: Option<u64>) -> bool {
    async fn check_range(url: &str, user_agent: &str, range: String) -> bool {
        match crate::http::client()
            .get(url)
            .timeout(Duration::from_secs(8))
            .header(sd_reqwest::header::USER_AGENT, user_agent)
            .header(sd_reqwest::header::RANGE, range)
            .send()
            .await
        {
            Ok(mut resp) => {
                let status = resp.status();
                if !status.is_success() {
                    tracing::debug!("Sondeo del stream rechazado: HTTP {status}");
                    return false;
                }
                match resp.chunk().await {
                    Ok(Some(bytes)) => !bytes.is_empty(),
                    Ok(None) => false,
                    Err(e) => {
                        let e = anyhow::Error::new(crate::http::redact(e));
                        tracing::debug!("Sondeo del stream interrumpido: {e:#}");
                        false
                    }
                }
            }
            Err(e) => {
                let e = anyhow::Error::new(crate::http::redact(e));
                tracing::debug!("Sondeo del stream sin respuesta: {e:#}");
                false
            }
        }
    }

    let start_ok = check_range(url, user_agent, "bytes=0-65535".into());
    let late_ok = async {
        const LATE_START: u64 = 1_100_000;
        match content_length {
            Some(total) if total > LATE_START => {
                let end = (LATE_START + 65_535).min(total - 1);
                check_range(url, user_agent, format!("bytes={LATE_START}-{end}")).await
            }
            _ => true,
        }
    };
    let (start_ok, late_ok) = tokio::join!(start_ok, late_ok);
    start_ok && late_ok
}

/// Carga el resto de páginas de una lista. Si algo falla se queda con lo que ya se obtuvo.
async fn load_remaining_pages<T: FromYtItem>(list: &mut Paginator<T>, query: &RustyPipeQuery) {
    let paging = list.extend_limit(query, MAX_LIBRARY_ITEMS);
    match tokio::time::timeout(LIBRARY_PAGING_TIMEOUT, paging).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => tracing::warn!("Lista incompleta, falló una página: {e}"),
        Err(_) => tracing::warn!("Lista incompleta, se agotó el tiempo de carga"),
    }
}

/// Respaldo opcional si el usuario tiene `yt-dlp` instalado y los clientes nativos fallan.
async fn resolve_via_ytdlp_fallback(video_id: &str) -> Result<ResolvedAudio> {
    let url = format!("https://music.youtube.com/watch?v={video_id}");
    let out = tokio::process::Command::new("yt-dlp")
        .args(["--no-playlist", "-f", "ba[ext=m4a]/ba", "-g", &url])
        .output()
        .await?;

    if !out.status.success() {
        return Err(anyhow!("yt-dlp fallback falló"));
    }
    let stream_url = String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()
        .unwrap_or("")
        .trim()
        .to_string();
    if stream_url.is_empty() {
        return Err(anyhow!("yt-dlp no devolvió URL"));
    }

    Ok(ResolvedAudio {
        url: stream_url,
        user_agent: "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36".to_string(),
        bitrate_kbps: 128,
        codec_label: "M4A (yt-dlp)".to_string(),
        loudness_db: None,
        duration_secs: None,
        content_length: None,
    })
}

fn best_thumbnail(thumbs: &[Thumbnail]) -> Option<String> {
    thumbs
        .iter()
        .max_by_key(|t| t.width.saturating_mul(t.height))
        .map(|t| t.url.clone())
}

fn join_artists(artists: &[rustypipe::model::ArtistId], by_va: bool) -> String {
    if artists.is_empty() {
        if by_va {
            "Varios artistas".to_string()
        } else {
            "Artista desconocido".to_string()
        }
    } else {
        artists
            .iter()
            .map(|a| a.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    }
}

fn map_track(t: TrackItem) -> Track {
    Track {
        id: t.id,
        title: t.name,
        artist: join_artists(&t.artists, t.by_va),
        album: t.album.map(|a| a.name),
        duration_secs: t.duration,
        cover_url: best_thumbnail(&t.cover),
    }
}

fn album_type_label(t: AlbumType) -> String {
    match t {
        AlbumType::Album => "Álbum".to_string(),
        AlbumType::Ep => "EP".to_string(),
        AlbumType::Single => "Sencillo".to_string(),
        AlbumType::Audiobook => "Audiolibro".to_string(),
        AlbumType::Show => "Programa".to_string(),
        _ => "Álbum".to_string(),
    }
}

fn map_album_item(a: AlbumItem) -> AlbumSummary {
    AlbumSummary {
        id: a.id,
        title: a.name,
        artist: join_artists(&a.artists, a.by_va),
        year: a.year,
        album_type: album_type_label(a.album_type),
        cover_url: best_thumbnail(&a.cover),
    }
}

fn map_artist_detail(mut a: MusicArtist) -> ArtistDetail {
    a.albums.sort_by_key(|album| {
        let kind = match album.album_type {
            AlbumType::Single => 2,
            AlbumType::Ep => 1,
            _ => 0,
        };
        (kind, std::cmp::Reverse(album.year))
    });
    ArtistDetail {
        id: a.id,
        name: a.name,
        top_tracks: a.tracks.into_iter().map(map_track).collect(),
        songs_playlist_id: a.tracks_playlist_id,
        albums: a.albums.into_iter().map(map_album_item).collect(),
    }
}

fn map_playlist_item(p: MusicPlaylistItem) -> PlaylistSummary {
    PlaylistSummary {
        id: p.id,
        title: p.name,
        owner: playlist_owner(p.channel.map(|c| c.name)),
        track_count: p.track_count,
    }
}

fn playlist_owner(channel: Option<String>) -> String {
    channel.unwrap_or_else(|| "YouTube Music".to_string())
}

fn map_playlist_detail(p: MusicPlaylist) -> AlbumDetail {
    AlbumDetail {
        summary: AlbumSummary {
            id: p.id.clone(),
            title: p.name,
            artist: playlist_owner(p.channel.map(|c| c.name)),
            year: None,
            album_type: "Playlist".to_string(),
            cover_url: best_thumbnail(&p.thumbnail),
        },
        tracks: p.tracks.items.into_iter().map(map_track).collect(),
        playlist_id: Some(p.id),
    }
}

fn map_album_detail(a: MusicAlbum) -> AlbumDetail {
    let cover_url = best_thumbnail(&a.cover);
    let summary = AlbumSummary {
        id: a.id,
        title: a.name,
        artist: join_artists(&a.artists, a.by_va),
        year: a.year,
        album_type: album_type_label(a.album_type),
        cover_url: cover_url.clone(),
    };

    let tracks = a
        .tracks
        .into_iter()
        .map(|t| {
            let mut mapped = map_track(t);
            if mapped.cover_url.is_none() {
                mapped.cover_url = cover_url.clone();
            }
            if mapped.album.is_none() {
                mapped.album = Some(summary.title.clone());
            }
            mapped
        })
        .collect();

    AlbumDetail {
        summary,
        tracks,
        playlist_id: a.playlist_id,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sapisidhash_prefers_sapisid_and_computes_known_vector() {
        let cookie = "__Secure-3PAPISID=fallback_val; SAPISID=test_sapisid; SID=abc";
        let auth = build_sapisidhash_at(cookie, "https://music.youtube.com", 1_700_000_000)
            .expect("should build SAPISIDHASH");

        // echo -n "1700000000 test_sapisid https://music.youtube.com" | sha1sum
        let mut expected = Sha1::new();
        expected.update(b"1700000000 test_sapisid https://music.youtube.com");
        let digest = expected.finalize();
        let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(auth, format!("SAPISIDHASH 1700000000_{hex}"));

        // Fallback a __Secure-3PAPISID cuando falta SAPISID
        let fallback_cookie = "__Secure-3PAPISID=only_3p; SID=abc";
        let auth_fb =
            build_sapisidhash_at(fallback_cookie, "https://music.youtube.com", 1_700_000_000)
                .expect("should fallback to __Secure-3PAPISID");
        let mut exp_fb = Sha1::new();
        exp_fb.update(b"1700000000 only_3p https://music.youtube.com");
        let hex_fb: String = exp_fb.finalize().iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(auth_fb, format!("SAPISIDHASH 1700000000_{hex_fb}"));
    }

    #[test]
    fn extract_like_status_matches_target_video_id_and_fallbacks() {
        let payload = serde_json::json!({
            "contents": {
                "otherTrack": {
                    "likeButtonRenderer": {
                        "target": { "videoId": "other_id" },
                        "likeStatus": "DISLIKE"
                    }
                },
                "playerOverlay": {
                    "likeButtonRenderer": {
                        "target": { "videoId": "target_123" },
                        "likeStatus": "LIKE"
                    }
                }
            }
        });
        assert_eq!(
            extract_like_status_from_next(&payload, "target_123"),
            Some(LikeStatus::Like)
        );
        assert_eq!(
            extract_like_status_from_next(&payload, "other_id"),
            Some(LikeStatus::Dislike)
        );

        let fallback_payload = serde_json::json!({
            "playerOverlays": {
                "likeButtonRenderer": {
                    "likeStatus": "INDIFFERENT"
                }
            }
        });
        assert_eq!(
            extract_like_status_from_next(&fallback_payload, "any_id"),
            Some(LikeStatus::Indifferent)
        );
    }

    #[test]
    fn extract_like_status_supports_viewmodel_and_framework_updates() {
        let vm_payload = serde_json::json!({
            "contents": {
                "likeButtonViewModel": {
                    "likeButtonViewModel": {
                        "likeStatusEntity": {
                            "key": "EgtpWjhwcVZTU01PWSA-KAE%3D",
                            "likeStatus": "LIKE"
                        }
                    }
                }
            }
        });
        assert_eq!(
            extract_like_status_from_next(&vm_payload, "iZ8pqVSSMOY"),
            Some(LikeStatus::Like)
        );

        let fw_payload = serde_json::json!({
            "frameworkUpdates": {
                "entityBatchUpdate": {
                    "mutations": [
                        {
                            "entityKey": "EgtpWjhwcVZTU01PWSA-KAE%3D",
                            "payload": {
                                "likeStatusEntity": {
                                    "key": "EgtpWjhwcVZTU01PWSA-KAE%3D",
                                    "likeStatus": "DISLIKE"
                                }
                            }
                        }
                    ]
                }
            }
        });
        assert_eq!(
            extract_like_status_from_next(&fw_payload, "iZ8pqVSSMOY"),
            Some(LikeStatus::Dislike)
        );
    }

    #[test]
    fn playback_tracking_url_rewrites_host_and_appends_params() {
        let url = build_playback_tracking_url(
            "https://s.youtube.com/api/stats/playback?ns=yt&el=detailpage&docid=abc123",
            "0123456789abcdef",
        );
        assert!(url.starts_with("https://music.youtube.com/api/stats/playback?ns=yt&el=detailpage&docid=abc123&"));
        assert!(url.contains("ver=2"));
        assert!(url.contains("c=WEB_REMIX"));
        assert!(url.contains("cpn=0123456789abcdef"));

        let cpn1 = generate_cpn();
        let cpn2 = generate_cpn();
        assert_eq!(cpn1.len(), 16);
        assert_eq!(cpn2.len(), 16);
        assert_ne!(cpn1, cpn2);
    }
}
