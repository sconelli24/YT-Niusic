use std::sync::Arc;

use yt_niusic::audio::prepare_decoded_stream;
use yt_niusic::player_js::PlayerJs;
use yt_niusic::ytm::YtmClient;

/// Prueba real contra YouTube Music (opt-in con `--ignored --nocapture`).
/// Verifica:
/// 1. Búsqueda de canciones y álbumes
/// 2. Carga de pistas de un álbum
/// 3. Recomendaciones automáticas de Google (Radio) + paginación de continuación
/// 4. Resolución del stream, descarga por bloques Range (`ChunkedYtStream`) y decodificación PCM real
#[tokio::test]
#[ignore]
async fn ytm_live_search_radio_and_stream() {
    let tmp = std::env::temp_dir().join("yt_niusic_integration_test");
    let _ = std::fs::create_dir_all(&tmp);
    let client = YtmClient::new(&tmp).expect("init YtmClient");

    let songs = client
        .search_songs("Daft Punk Instant Crush")
        .await
        .expect("search_songs");
    assert!(!songs.is_empty(), "should return songs");
    let first_song = &songs[0];
    println!(
        "Song: {} - {} ({})",
        first_song.title, first_song.artist, first_song.id
    );

    let albums = client
        .search_albums("Random Access Memories")
        .await
        .expect("search_albums");
    assert!(!albums.is_empty(), "should return albums");
    let first_album = &albums[0];
    println!(
        "Album: {} - {} ({})",
        first_album.title, first_album.artist, first_album.id
    );

    let detail = client
        .get_album(&first_album.id)
        .await
        .expect("get_album");
    assert!(!detail.tracks.is_empty(), "album should contain tracks");
    println!("Album tracks: {}", detail.tracks.len());

    let radio = client
        .get_radio_for_track(&first_song.id)
        .await
        .expect("get_radio_for_track");
    assert!(
        !radio.tracks.is_empty(),
        "Google radio should return recommended tracks"
    );
    println!(
        "Radio recommendations: {} (has continuation: {})",
        radio.tracks.len(),
        radio.continuation.is_some()
    );

    if let Some(ctoken) = &radio.continuation {
        let next_page = client
            .get_radio_continuation(ctoken, radio.visitor_data.as_deref())
            .await
            .expect("get_radio_continuation");
        println!(
            "Radio continuation page: {} tracks",
            next_page.tracks.len()
        );
        assert!(
            !next_page.tracks.is_empty(),
            "continuation should return more recommended tracks"
        );
    }

    let stream = client
        .resolve_audio_stream(&first_song.id)
        .await
        .expect("resolve_audio_stream");
    println!(
        "Resolved stream: {} ({} kbps, size={:?})",
        stream.codec_label, stream.bitrate_kbps, stream.content_length
    );
    assert!(stream.url.starts_with("https://"));

    let (mut decoder, total_dur) = prepare_decoded_stream(&stream)
        .await
        .expect("prepare_decoded_stream via ChunkedYtStream");
    println!("Decoded duration: {total_dur:?}");

    // Verifica que podemos hacer seek más allá de los 70 segundos (>1 MB, superando el antiguo corte de 50s)
    // y seguir decodificando muestras PCM reales sin errores 403.
    let decoded_samples = tokio::task::spawn_blocking(move || {
        use rodio::Source;
        let _ = decoder.try_seek(std::time::Duration::from_secs(75));
        let mut count = 0usize;
        for _ in 0..8192 {
            if decoder.next().is_some() {
                count += 1;
            } else {
                break;
            }
        }
        count
    })
    .await
    .expect("join decode task");

    println!("Decoded PCM samples verified past 75s: {decoded_samples}");
    assert_eq!(
        decoded_samples, 8192,
        "should decode live AAC audio frames past the 1MB/50s mark"
    );

    let _ = std::fs::remove_dir_all(&tmp);
}

/// Una playlist pública de más de 100 canciones debe cargarse completa, no solo su primera página.
#[tokio::test]
#[ignore]
async fn ytm_live_playlist_loads_every_page() {
    let tmp = std::env::temp_dir().join("yt_niusic_playlist_test");
    let _ = std::fs::create_dir_all(&tmp);
    let client = YtmClient::new(&tmp).expect("init YtmClient");

    let playlist = client
        .get_playlist("PL5dDx681T4bR7ZF1IuWzOv1omlRbE7PiJ")
        .await
        .expect("get_playlist");
    println!(
        "Playlist: {} ({} tracks)",
        playlist.summary.title,
        playlist.tracks.len()
    );
    assert!(playlist.tracks.len() > 100, "should load past the first page");

    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
#[ignore]
async fn ytm_live_artist_page_lists_songs_and_albums() {
    let tmp = std::env::temp_dir().join("yt_niusic_artist_test");
    let _ = std::fs::create_dir_all(&tmp);
    let client = YtmClient::new(&tmp).expect("init YtmClient");

    let artists = client.search_artists("tool").await.expect("search_artists");
    assert_eq!(artists[0].name, "TOOL");

    let artist = client.get_artist(&artists[0].id).await.expect("get_artist");
    println!(
        "{}: {} top tracks, {} releases",
        artist.name,
        artist.top_tracks.len(),
        artist.albums.len()
    );
    assert!(!artist.top_tracks.is_empty());
    assert!(artist.albums.iter().any(|a| a.title == "Lateralus"));

    let playlist_id = artist.songs_playlist_id.expect("songs playlist");
    let songs = client.get_playlist(&playlist_id).await.expect("all songs");
    println!("All songs: {}", songs.tracks.len());
    assert!(songs.tracks.len() > artist.top_tracks.len());
}

#[tokio::test]
#[ignore]
async fn ytm_live_lyrics_are_optional() {
    let tmp = std::env::temp_dir().join("yt_niusic_lyrics_test");
    let _ = std::fs::create_dir_all(&tmp);
    let client = YtmClient::new(&tmp).expect("init YtmClient");

    for (query, has_lyrics) in [
        ("Daft Punk Instant Crush", true),
        ("Glenn Gould Goldberg Variations Aria", false),
    ] {
        let song = client.search_songs(query).await.expect("search").remove(0);
        let lyrics = client.get_lyrics(&song.id).await.expect("get_lyrics");
        println!("{}: {:?}", song.title, lyrics.as_ref().map(|l| &l.source));
        assert_eq!(lyrics.is_some_and(|l| l.body.lines().count() > 10), has_lyrics);
    }

    let _ = std::fs::remove_dir_all(&tmp);
}

/// Avisa si YouTube cambia su reproductor y deja de poder descifrarse el audio Premium.
#[tokio::test]
#[ignore]
async fn ytm_live_player_can_still_be_deciphered() {
    let player = Arc::new(PlayerJs::fetch().await.expect("fetch player"));
    let signature: String = ('a'..='z').chain('A'..='Z').chain('0'..='9').cycle().take(104).collect();
    let url = "https%3A%2F%2Frr1.googlevideo.com%2Fvideoplayback%3Fitag%3D141%26n%3DAbCdEfGhIjKlMnOpQ";

    let started = std::time::Instant::now();
    let result = player
        .decipher(&format!("s={signature}&sp=sig&url={url}"))
        .await
        .expect("decipher");
    println!("Deciphered in {:?}", started.elapsed());

    assert!(result.contains("itag=141") && result.contains("&sig="));
    assert!(!result.contains(&signature), "signature should be transformed");
    assert!(!result.contains("AbCdEfGhIjKlMnOpQ"), "n should be transformed");
}

/// Usa la sesión guardada por la app. Solo lee, y no imprime datos del historial.
#[tokio::test]
#[ignore]
async fn ytm_live_history() {
    let paths = yt_niusic::config::AppPaths::resolve().expect("data dir");
    let client = YtmClient::new(&paths.data_dir).expect("init YtmClient");

    let tracks = client.get_history().await.expect("get_history");
    assert!(!tracks.is_empty(), "should return tracks");
    let count = |has: fn(&yt_niusic::ytm::Track) -> bool| tracks.iter().filter(|t| has(t)).count();
    println!(
        "{} tracks // {} with album, {} with duration, {} with cover, {} without artist, {} with dots in artist",
        tracks.len(),
        count(|t| t.album.is_some()),
        count(|t| t.duration_secs.is_some()),
        count(|t| t.cover_url.is_some()),
        count(|t| t.artist == "Artista desconocido"),
        count(|t| t.artist.contains('•')),
    );
    assert!(tracks.iter().all(|t| !t.id.is_empty() && !t.title.is_empty()));
}
