//! Lógica de reproducción sin E/S.
//!
//! [`PlaybackController`] decide qué suena y qué hacer cuando algo falla o llega tarde. No toca la red
//! ni el audio: cada método devuelve los [`Effect`] que la interfaz debe ejecutar.

use std::time::Duration;

use crate::audio::{PlaybackSnapshot, PlaybackStatus};
use crate::queue::{PlaybackQueue, RadioFetchRequest, RadioSeed};
use crate::ytm::{RadioPage, ResolvedAudio, Track};

/// Canciones seguidas que se saltan antes de rendirse (p. ej. si no hay internet).
const MAX_CONSECUTIVE_FAILURES: u8 = 3;
/// Páginas de radio sin nada nuevo que se toleran mientras se espera la siguiente canción.
const MAX_EMPTY_RADIO_PAGES: u8 = 3;
const PREFETCH_WINDOW: Duration = Duration::from_secs(20);
/// Pasado este punto, "anterior" reinicia la canción en vez de volver a la previa.
const RESTART_THRESHOLD: Duration = Duration::from_secs(4);

#[derive(Debug, Clone)]
pub enum Effect {
    /// Hay una canción nueva en curso: actualizar metadatos y calificación.
    TrackChanged(Track),
    StopAudio,
    Pause,
    Resume,
    Seek(Duration),
    ResolveStream {
        request_id: u64,
        track_id: String,
    },
    PlayStream {
        track_id: String,
        stream: ResolvedAudio,
    },
    Prefetch {
        track_id: String,
    },
    FetchRadio {
        request_id: u64,
        request: RadioFetchRequest,
    },
    /// La duración real de la canción en curso difiere de la anunciada.
    DurationChanged,
    Status(String),
}

pub struct PlaybackController {
    queue: PlaybackQueue,
    status: PlaybackStatus,
    position: Duration,
    duration: Option<Duration>,
    codec_label: Option<String>,

    /// `true` cuando el motor de audio tiene la canción en curso. Mientras se resuelve su stream el
    /// snapshot del motor aún describe a la anterior y se ignora.
    engine_attached: bool,
    play_request_id: u64,
    radio_request_id: u64,
    /// La cola se vació y la próxima página de radio debe arrancar sola.
    waiting_for_radio: bool,
    empty_radio_pages: u8,
    consecutive_failures: u8,

    prefetched: Option<(String, ResolvedAudio)>,
    prefetch_in_flight: Option<String>,
    prefetch_failed: Option<String>,
}

impl PlaybackController {
    pub fn new(autoplay_enabled: bool) -> Self {
        Self {
            queue: PlaybackQueue::new(autoplay_enabled),
            status: PlaybackStatus::Idle,
            position: Duration::ZERO,
            duration: None,
            codec_label: None,
            engine_attached: false,
            play_request_id: 0,
            radio_request_id: 0,
            waiting_for_radio: false,
            empty_radio_pages: 0,
            consecutive_failures: 0,
            prefetched: None,
            prefetch_in_flight: None,
            prefetch_failed: None,
        }
    }

    pub fn queue(&self) -> &PlaybackQueue {
        &self.queue
    }

    pub fn status(&self) -> &PlaybackStatus {
        &self.status
    }

    pub fn position(&self) -> Duration {
        self.position
    }

    pub fn duration(&self) -> Option<Duration> {
        self.duration
    }

    pub fn codec_label(&self) -> Option<&str> {
        self.codec_label.as_deref()
    }

    // --- Acciones del usuario ---

    /// Reproduce una canción suelta y arma la radio a partir de ella.
    pub fn play_single(&mut self, track: Track) -> Vec<Effect> {
        self.start_new_queue();
        let radio = self.queue.play_single_track(track);
        self.begin_current(radio)
    }

    /// Reproduce una lista (álbum, playlist, Me gusta) desde `start_index`.
    pub fn play_list(
        &mut self,
        tracks: Vec<Track>,
        start_index: usize,
        playlist_id: Option<String>,
    ) -> Vec<Effect> {
        if tracks.is_empty() {
            return Vec::new();
        }
        self.start_new_queue();
        let radio = self.queue.play_track_list(tracks, start_index, playlist_id);
        self.begin_current(radio)
    }

    pub fn jump_to(&mut self, index: usize) -> Vec<Effect> {
        let Some((_, radio)) = self.queue.jump_to_upcoming(index) else {
            return Vec::new();
        };
        self.consecutive_failures = 0;
        self.begin_current(radio)
    }

    pub fn skip_next(&mut self) -> Vec<Effect> {
        self.consecutive_failures = 0;
        self.advance()
    }

    pub fn previous(&mut self) -> Vec<Effect> {
        let audible = matches!(
            self.status,
            PlaybackStatus::Playing | PlaybackStatus::Paused
        );
        if audible && self.position > RESTART_THRESHOLD {
            return self.seek_to(Duration::ZERO);
        }
        if self.queue.go_previous().is_none() {
            return Vec::new();
        }
        self.consecutive_failures = 0;
        self.begin_current(RadioFetchRequest::None)
    }

    pub fn play(&mut self) -> Vec<Effect> {
        match self.status {
            PlaybackStatus::Paused => {
                self.status = PlaybackStatus::Playing;
                vec![Effect::Resume]
            }
            PlaybackStatus::Idle | PlaybackStatus::Error(_) => {
                self.consecutive_failures = 0;
                self.begin_current(RadioFetchRequest::None)
            }
            PlaybackStatus::Playing | PlaybackStatus::Buffering => Vec::new(),
        }
    }

    pub fn pause(&mut self) -> Vec<Effect> {
        if self.status != PlaybackStatus::Playing {
            return Vec::new();
        }
        self.status = PlaybackStatus::Paused;
        vec![Effect::Pause]
    }

    pub fn toggle_pause(&mut self) -> Vec<Effect> {
        if self.status == PlaybackStatus::Playing {
            self.pause()
        } else {
            self.play()
        }
    }

    pub fn stop(&mut self) -> Vec<Effect> {
        // Invalida una resolución en curso para que no arranque después de detener
        self.play_request_id += 1;
        self.engine_attached = false;
        self.waiting_for_radio = false;
        self.status = PlaybackStatus::Idle;
        self.position = Duration::ZERO;
        vec![Effect::StopAudio]
    }

    pub fn seek_to(&mut self, position: Duration) -> Vec<Effect> {
        if !self.engine_attached {
            return Vec::new();
        }
        self.position = position;
        vec![Effect::Seek(position)]
    }

    pub fn seek_by(&mut self, delta_secs: i64) -> Vec<Effect> {
        let delta = Duration::from_secs(delta_secs.unsigned_abs());
        let target = if delta_secs >= 0 {
            let max = self.duration.unwrap_or(Duration::from_secs(3600));
            (self.position + delta).min(max)
        } else {
            self.position.saturating_sub(delta)
        };
        self.seek_to(target)
    }

    pub fn enqueue(&mut self, track: Track) {
        self.queue.enqueue_track(track);
    }

    pub fn remove_upcoming(&mut self, index: usize) -> Vec<Effect> {
        self.queue.remove_upcoming(index);
        let radio = self.queue.check_refill_needed();
        self.fetch_radio(radio)
    }

    pub fn set_autoplay(&mut self, enabled: bool) -> Vec<Effect> {
        if !enabled {
            self.discard_pending_radio();
            self.queue.set_radio_loading(false);
        }
        let radio = self.queue.set_autoplay(enabled);
        self.fetch_radio(radio)
    }

    // --- Resultados de red y estado del motor ---

    pub fn on_stream_resolved(
        &mut self,
        request_id: u64,
        track_id: String,
        result: Result<ResolvedAudio, String>,
    ) -> Vec<Effect> {
        if request_id != self.play_request_id {
            return Vec::new();
        }
        match result {
            Ok(stream) => vec![self.attach_stream(track_id, stream)],
            Err(e) => self.on_track_failed(e),
        }
    }

    pub fn on_prefetch_resolved(
        &mut self,
        track_id: String,
        result: Result<ResolvedAudio, String>,
    ) {
        if self.prefetch_in_flight.as_deref() == Some(track_id.as_str()) {
            self.prefetch_in_flight = None;
        }
        match result {
            Ok(stream) => self.prefetched = Some((track_id, stream)),
            // Se volverá a intentar una sola vez, cuando le toque sonar
            Err(_) => self.prefetch_failed = Some(track_id),
        }
    }

    pub fn on_radio_loaded(
        &mut self,
        request_id: u64,
        result: Result<RadioPage, String>,
        fallback_seed: Option<RadioSeed>,
    ) -> Vec<Effect> {
        if request_id != self.radio_request_id {
            return Vec::new();
        }
        match result {
            Ok(page) => {
                let added = self.queue.apply_radio_page(page);
                let mut effects = Vec::new();
                if added > 0 {
                    effects.push(Effect::Status(format!(
                        "GOOGLE RADIO // +{added} RECOMMENDATIONS"
                    )));
                }
                if self.waiting_for_radio {
                    effects.extend(self.resume_after_radio());
                }
                effects
            }
            Err(e) => {
                self.queue.set_radio_loading(false);
                if let Some(seed) = fallback_seed {
                    self.queue.set_radio_loading(true);
                    return self.fetch_radio(RadioFetchRequest::Initial(seed));
                }
                let mut effects = vec![Effect::Status(format!("RADIO ERR: {e}"))];
                if std::mem::take(&mut self.waiting_for_radio) && !self.queue.upcoming().is_empty()
                {
                    effects.extend(self.advance());
                }
                effects
            }
        }
    }

    /// Incorpora el estado del motor de audio. Debe llamarse periódicamente.
    pub fn on_engine_snapshot(&mut self, snap: PlaybackSnapshot) -> Vec<Effect> {
        if !self.engine_attached {
            return Vec::new();
        }
        self.status = snap.status;
        self.position = snap.position;
        if snap.codec_label.is_some() {
            self.codec_label = snap.codec_label;
        }
        let mut effects = Vec::new();
        if snap.duration.is_some() && snap.duration != self.duration {
            self.duration = snap.duration;
            effects.push(Effect::DurationChanged);
        }

        if let PlaybackStatus::Error(e) = &self.status {
            let error = e.clone();
            effects.extend(self.on_track_failed(error));
            return effects;
        }
        if self.status == PlaybackStatus::Playing {
            self.consecutive_failures = 0;
        }

        let current_id = self.queue.current().map(|t| t.id.as_str());
        if snap.ended_track_id.is_some() && snap.ended_track_id.as_deref() == current_id {
            effects.extend(self.advance());
            return effects;
        }
        effects.extend(self.prefetch_next());
        effects
    }

    // --- Interno ---

    fn start_new_queue(&mut self) {
        self.consecutive_failures = 0;
        self.discard_pending_radio();
    }

    /// Una respuesta de radio pedida para la cola anterior no debe mezclarse con la nueva.
    fn discard_pending_radio(&mut self) {
        self.radio_request_id += 1;
        self.waiting_for_radio = false;
    }

    fn begin_current(&mut self, radio: RadioFetchRequest) -> Vec<Effect> {
        let Some(track) = self.queue.current().cloned() else {
            return Vec::new();
        };
        self.play_request_id += 1;
        self.waiting_for_radio = false;
        self.prefetch_failed = None;
        self.position = Duration::ZERO;
        self.duration = track.duration_secs.map(|s| Duration::from_secs(s.into()));
        self.codec_label = None;
        self.status = PlaybackStatus::Buffering;

        let track_id = track.id.clone();
        let mut effects = vec![
            Effect::Status(format!("BUFFERING: {} — {}", track.title, track.artist)),
            Effect::TrackChanged(track),
        ];
        match self.prefetched.take() {
            Some((id, stream)) if id == track_id => {
                effects.push(self.attach_stream(track_id, stream));
            }
            _ => {
                self.engine_attached = false;
                effects.push(Effect::StopAudio);
                effects.push(Effect::ResolveStream {
                    request_id: self.play_request_id,
                    track_id,
                });
            }
        }
        effects.extend(self.fetch_radio(radio));
        effects
    }

    fn attach_stream(&mut self, track_id: String, stream: ResolvedAudio) -> Effect {
        self.engine_attached = true;
        self.codec_label = Some(stream.codec_label.clone());
        if let Some(secs) = stream.duration_secs {
            self.duration = Some(Duration::from_secs(secs.into()));
        }
        Effect::PlayStream { track_id, stream }
    }

    fn advance(&mut self) -> Vec<Effect> {
        if let Some((_, radio)) = self.queue.advance_next() {
            return self.begin_current(radio);
        }
        let radio = self.queue.check_refill_needed();
        if self.queue.autoplay_enabled && self.queue.is_radio_loading() {
            self.waiting_for_radio = true;
            self.empty_radio_pages = 0;
            let mut effects = vec![Effect::Status("FETCHING GOOGLE RADIO...".into())];
            effects.extend(self.fetch_radio(radio));
            return effects;
        }
        Vec::new()
    }

    fn resume_after_radio(&mut self) -> Vec<Effect> {
        if !self.queue.upcoming().is_empty() {
            return self.advance();
        }
        self.empty_radio_pages += 1;
        if self.empty_radio_pages < MAX_EMPTY_RADIO_PAGES {
            let radio = self.queue.check_refill_needed();
            return self.fetch_radio(radio);
        }
        self.waiting_for_radio = false;
        vec![Effect::Status(
            "GOOGLE RADIO // NO NEW RECOMMENDATIONS".into(),
        )]
    }

    /// La canción en curso no se pudo reproducir: salta a la siguiente, salvo que ya fallaran varias.
    fn on_track_failed(&mut self, error: String) -> Vec<Effect> {
        self.engine_attached = false;
        self.consecutive_failures += 1;
        let title = self
            .queue
            .current()
            .map(|t| t.title.clone())
            .unwrap_or_default();
        self.status = PlaybackStatus::Error(error.clone());

        if self.consecutive_failures >= MAX_CONSECUTIVE_FAILURES {
            self.consecutive_failures = 0;
            return vec![Effect::Status(format!(
                "PLAY ERR: STOPPED AFTER {MAX_CONSECUTIVE_FAILURES} FAILED TRACKS // {error}"
            ))];
        }

        let mut effects = self.advance();
        effects.push(Effect::Status(if effects.is_empty() {
            format!("PLAY ERR: {error}")
        } else {
            format!("SKIPPED: {title} // {error}")
        }));
        effects
    }

    fn fetch_radio(&mut self, request: RadioFetchRequest) -> Vec<Effect> {
        if request == RadioFetchRequest::None {
            return Vec::new();
        }
        self.radio_request_id += 1;
        vec![Effect::FetchRadio {
            request_id: self.radio_request_id,
            request,
        }]
    }

    fn prefetch_next(&mut self) -> Option<Effect> {
        let remaining = self.duration?.checked_sub(self.position)?;
        if remaining.is_zero() || remaining > PREFETCH_WINDOW {
            return None;
        }
        let next_id = &self.queue.upcoming().front()?.id;
        let handled = self
            .prefetched
            .as_ref()
            .is_some_and(|(id, _)| id == next_id)
            || self.prefetch_in_flight.as_ref() == Some(next_id)
            || self.prefetch_failed.as_ref() == Some(next_id);
        if handled {
            return None;
        }
        let track_id = next_id.clone();
        self.prefetch_in_flight = Some(track_id.clone());
        Some(Effect::Prefetch { track_id })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: &str) -> Track {
        Track {
            id: id.into(),
            title: format!("Song {id}"),
            artist: "Artist".into(),
            album: None,
            duration_secs: Some(200),
            cover_url: None,
        }
    }

    fn tracks(ids: &[&str]) -> Vec<Track> {
        ids.iter().map(|id| track(id)).collect()
    }

    fn stream() -> ResolvedAudio {
        ResolvedAudio {
            url: "https://example.com/a".into(),
            user_agent: "ua".into(),
            bitrate_kbps: 128,
            codec_label: "AAC 128 kbps".into(),
            loudness_db: None,
            duration_secs: Some(200),
            content_length: None,
        }
    }

    fn radio(ids: &[&str]) -> Result<RadioPage, String> {
        Ok(RadioPage {
            tracks: tracks(ids),
            continuation: None,
            visitor_data: None,
        })
    }

    fn snapshot(status: PlaybackStatus, position_secs: u64) -> PlaybackSnapshot {
        PlaybackSnapshot {
            status,
            position: Duration::from_secs(position_secs),
            duration: Some(Duration::from_secs(200)),
            ..Default::default()
        }
    }

    fn ended(id: &str) -> PlaybackSnapshot {
        PlaybackSnapshot {
            ended_track_id: Some(id.into()),
            ..snapshot(PlaybackStatus::Idle, 200)
        }
    }

    fn resolve_request(effects: &[Effect]) -> Option<(u64, String)> {
        effects.iter().find_map(|e| match e {
            Effect::ResolveStream {
                request_id,
                track_id,
            } => Some((*request_id, track_id.clone())),
            _ => None,
        })
    }

    fn radio_request(effects: &[Effect]) -> Option<u64> {
        effects.iter().find_map(|e| match e {
            Effect::FetchRadio { request_id, .. } => Some(*request_id),
            _ => None,
        })
    }

    fn prefetches(effects: &[Effect]) -> bool {
        effects.iter().any(|e| matches!(e, Effect::Prefetch { .. }))
    }

    fn current(player: &PlaybackController) -> &str {
        &player.queue().current().unwrap().id
    }

    /// Resuelve con éxito la canción pedida en `effects` y la deja sonando.
    fn start(player: &mut PlaybackController, effects: &[Effect]) {
        let (request_id, id) = resolve_request(effects).expect("should resolve a stream");
        player.on_stream_resolved(request_id, id, Ok(stream()));
        player.on_engine_snapshot(snapshot(PlaybackStatus::Playing, 1));
        assert_eq!(player.status(), &PlaybackStatus::Playing);
    }

    #[test]
    fn unplayable_track_is_skipped() {
        let mut p = PlaybackController::new(false);
        let fx = p.play_list(tracks(&["a", "b"]), 0, None);
        let (request_id, id) = resolve_request(&fx).unwrap();

        let fx = p.on_stream_resolved(request_id, id, Err("blocked".into()));
        assert_eq!(current(&p), "b");
        assert_eq!(resolve_request(&fx).unwrap().1, "b");
        assert!(matches!(fx.last(), Some(Effect::Status(s)) if s.contains("Song a")));
    }

    #[test]
    fn decoder_failure_reported_by_engine_is_skipped_too() {
        let mut p = PlaybackController::new(false);
        let fx = p.play_list(tracks(&["a", "b"]), 0, None);
        start(&mut p, &fx);

        p.on_engine_snapshot(snapshot(PlaybackStatus::Error("decode".into()), 0));
        assert_eq!(current(&p), "b");
        assert_eq!(p.status(), &PlaybackStatus::Buffering);
    }

    #[test]
    fn stops_after_several_failures_in_a_row() {
        let mut p = PlaybackController::new(false);
        let mut fx = p.play_list(tracks(&["a", "b", "c", "d", "e"]), 0, None);
        while let Some((request_id, id)) = resolve_request(&fx) {
            fx = p.on_stream_resolved(request_id, id, Err("offline".into()));
        }
        assert_eq!(current(&p), "c");

        // El error sigue visible aunque el motor informe otra cosa, y se puede reintentar
        p.on_engine_snapshot(snapshot(PlaybackStatus::Idle, 0));
        assert!(matches!(p.status(), PlaybackStatus::Error(_)));
        let fx = p.toggle_pause();
        assert_eq!(resolve_request(&fx).unwrap().1, "c");
    }

    #[test]
    fn a_track_that_plays_resets_the_failure_count() {
        let mut p = PlaybackController::new(false);
        let mut fx = p.play_list(tracks(&["a", "b", "c", "d", "e", "f"]), 0, None);
        for _ in 0..2 {
            let (request_id, id) = resolve_request(&fx).unwrap();
            fx = p.on_stream_resolved(request_id, id, Err("blocked".into()));
        }
        start(&mut p, &fx);
        fx = p.on_engine_snapshot(ended("c"));
        let (request_id, id) = resolve_request(&fx).unwrap();
        p.on_stream_resolved(request_id, id, Err("blocked".into()));
        assert_eq!(current(&p), "e");
    }

    #[test]
    fn skipping_stops_the_previous_audio_and_ignores_its_state() {
        let mut p = PlaybackController::new(false);
        let fx = p.play_list(tracks(&["a", "b"]), 0, None);
        start(&mut p, &fx);

        let fx = p.skip_next();
        assert!(fx.iter().any(|e| matches!(e, Effect::StopAudio)));
        p.on_engine_snapshot(snapshot(PlaybackStatus::Playing, 90));
        assert_eq!(p.status(), &PlaybackStatus::Buffering);
        assert_eq!(p.position(), Duration::ZERO);
        assert!(p.seek_by(10).is_empty());
    }

    #[test]
    fn late_radio_starts_playing_when_the_queue_ran_out() {
        let mut p = PlaybackController::new(true);
        let fx = p.play_single(track("a"));
        let radio_id = radio_request(&fx).unwrap();
        start(&mut p, &fx);

        assert!(resolve_request(&p.on_engine_snapshot(ended("a"))).is_none());
        let fx = p.on_radio_loaded(radio_id, radio(&["b", "c"]), None);
        assert_eq!(resolve_request(&fx).unwrap().1, "b");
    }

    #[test]
    fn radio_does_not_interrupt_a_track_that_is_still_playing() {
        let mut p = PlaybackController::new(true);
        let fx = p.play_single(track("a"));
        let radio_id = radio_request(&fx).unwrap();
        start(&mut p, &fx);

        let fx = p.on_radio_loaded(radio_id, radio(&["b"]), None);
        assert!(resolve_request(&fx).is_none());
        assert_eq!(current(&p), "a");
    }

    #[test]
    fn repeated_radio_pages_do_not_loop_forever() {
        let mut p = PlaybackController::new(true);
        let mut fx = p.play_single(track("a"));
        let mut radio_id = radio_request(&fx);
        start(&mut p, &fx);
        p.on_engine_snapshot(ended("a"));

        let mut requests = 0;
        while let Some(id) = radio_id {
            requests += 1;
            assert!(requests <= 10, "should give up");
            fx = p.on_radio_loaded(id, radio(&["a"]), None);
            radio_id = radio_request(&fx);
        }
        assert_eq!(requests, usize::from(MAX_EMPTY_RADIO_PAGES));
    }

    #[test]
    fn opening_an_album_discards_the_previous_radio() {
        let mut p = PlaybackController::new(true);
        let old_radio = radio_request(&p.play_single(track("a"))).unwrap();

        p.play_list(tracks(&["x", "y"]), 0, Some("album".into()));
        p.on_radio_loaded(old_radio, radio(&["b", "c"]), None);
        let upcoming: Vec<_> = p.queue().upcoming().iter().map(|t| t.id.as_str()).collect();
        assert_eq!(upcoming, ["y"]);
    }

    #[test]
    fn short_album_requests_its_own_radio_while_another_was_loading() {
        let mut p = PlaybackController::new(true);
        p.play_single(track("a"));
        let fx = p.play_list(tracks(&["x", "y"]), 0, Some("album".into()));
        let album_radio = radio_request(&fx).expect("album should request its own radio");

        p.on_radio_loaded(album_radio, radio(&["z"]), None);
        assert_eq!(p.queue().upcoming().back().unwrap().id, "z");
    }

    #[test]
    fn failed_prefetch_is_not_retried_until_the_track_is_due() {
        let mut p = PlaybackController::new(false);
        let fx = p.play_list(tracks(&["a", "b"]), 0, None);
        start(&mut p, &fx);

        let near_end = || snapshot(PlaybackStatus::Playing, 190);
        assert!(prefetches(&p.on_engine_snapshot(near_end())));
        assert!(!prefetches(&p.on_engine_snapshot(near_end())));
        p.on_prefetch_resolved("b".into(), Err("blocked".into()));
        assert!(!prefetches(&p.on_engine_snapshot(near_end())));

        let fx = p.on_engine_snapshot(ended("a"));
        assert_eq!(resolve_request(&fx).unwrap().1, "b");
    }

    #[test]
    fn prefetched_track_plays_without_resolving_again() {
        let mut p = PlaybackController::new(false);
        let fx = p.play_list(tracks(&["a", "b"]), 0, None);
        start(&mut p, &fx);
        p.on_prefetch_resolved("b".into(), Ok(stream()));

        let fx = p.on_engine_snapshot(ended("a"));
        assert!(resolve_request(&fx).is_none());
        assert!(
            fx.iter()
                .any(|e| matches!(e, Effect::PlayStream { track_id, .. } if track_id == "b"))
        );
    }

    #[test]
    fn stopping_cancels_a_stream_that_was_still_resolving() {
        let mut p = PlaybackController::new(false);
        let fx = p.play_list(tracks(&["a"]), 0, None);
        let (request_id, id) = resolve_request(&fx).unwrap();
        p.stop();
        assert!(
            p.on_stream_resolved(request_id, id, Ok(stream()))
                .is_empty()
        );
        assert_eq!(p.status(), &PlaybackStatus::Idle);
    }

    #[test]
    fn disabling_autoplay_discards_pending_radio() {
        let mut p = PlaybackController::new(true);
        let radio_id = radio_request(&p.play_single(track("a"))).unwrap();
        p.set_autoplay(false);
        p.on_radio_loaded(radio_id, radio(&["b"]), None);
        assert!(p.queue().upcoming().is_empty());
    }
}
