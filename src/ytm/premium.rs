//! Audio de 256 kbps para cuentas con YouTube Music Premium.
//!
//! YouTube solo lo ofrece a clientes con sesión, con la URL cifrada (ver [`crate::player_js`]). Si algo
//! falla no se devuelve error: la reproducción sigue con el stream normal.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};

use super::{
    ResolvedAudio, YTM_UA, YtmClient, best_aac_format, probe_stream_url, resolved_from_format,
};
use crate::player_js::PlayerJs;

/// Bitrate a partir del cual un stream AAC es de Premium (el normal ronda los 130 kbps).
const PREMIUM_MIN_BITRATE: u64 = 192_000;
/// Espera máxima antes de seguir con la calidad normal.
const PREMIUM_TIMEOUT: Duration = Duration::from_secs(6);
const PLAYER_MAX_AGE: Duration = Duration::from_secs(12 * 60 * 60);
const MAX_MISSES: u8 = 3;
const PAUSE_AFTER_MISSES: Duration = Duration::from_secs(30 * 60);

#[derive(Default)]
pub(super) struct PremiumState {
    availability: Mutex<Availability>,
    player: tokio::sync::Mutex<Option<(Arc<PlayerJs>, Instant)>>,
}

impl PremiumState {
    fn availability(&self) -> MutexGuard<'_, Availability> {
        self.availability
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Olvida lo aprendido sobre la cuenta anterior.
    pub(super) fn reset(&self) {
        *self.availability() = Availability::default();
    }

    async fn player(&self) -> Result<Arc<PlayerJs>> {
        let mut cached = self.player.lock().await;
        if let Some((player, fetched)) = cached.as_ref()
            && fetched.elapsed() < PLAYER_MAX_AGE
        {
            return Ok(player.clone());
        }
        let player = Arc::new(PlayerJs::fetch().await?);
        *cached = Some((player.clone(), Instant::now()));
        Ok(player)
    }
}

/// Decide si vale la pena pedir el stream Premium, para no demorar a cuentas que no lo tienen.
#[derive(Default)]
struct Availability {
    confirmed: bool,
    misses: u8,
    paused_until: Option<Instant>,
}

impl Availability {
    fn should_try(&self, now: Instant) -> bool {
        self.paused_until.is_none_or(|until| now >= until)
    }

    fn found(&mut self) {
        *self = Self {
            confirmed: true,
            ..Self::default()
        };
    }

    /// La canción no tiene 256 kbps. En una cuenta Premium es normal; en otra, señal de que no lo es.
    fn absent(&mut self, now: Instant) {
        if !self.confirmed {
            self.failed(now);
        }
    }

    fn failed(&mut self, now: Instant) {
        self.misses += 1;
        if self.misses >= MAX_MISSES {
            self.misses = 0;
            self.paused_until = Some(now + PAUSE_AFTER_MISSES);
        }
    }
}

impl YtmClient {
    /// Stream de 256 kbps de la canción, o `None` si la cuenta o la canción no lo tienen.
    pub(super) async fn premium_stream(&self, video_id: &str) -> Option<ResolvedAudio> {
        if !self.auth_status().has_cookie || !self.premium.availability().should_try(Instant::now())
        {
            return None;
        }

        // En una tarea aparte: si se agota la espera, el reproductor termina de bajar para la próxima
        let client = self.clone();
        let id = video_id.to_string();
        let search = tokio::spawn(async move { client.find_premium_stream(&id).await });
        let result = match tokio::time::timeout(PREMIUM_TIMEOUT, search).await {
            Ok(Ok(result)) => result,
            Ok(Err(e)) => Err(e.into()),
            Err(_) => Err(anyhow!("se agotó la espera")),
        };

        let mut availability = self.premium.availability();
        match result {
            Ok(Some(stream)) => {
                availability.found();
                Some(stream)
            }
            Ok(None) => {
                availability.absent(Instant::now());
                None
            }
            Err(e) => {
                tracing::warn!("Sin audio Premium para {video_id}, sigo con el normal: {e:#}");
                availability.failed(Instant::now());
                None
            }
        }
    }

    async fn find_premium_stream(&self, video_id: &str) -> Result<Option<ResolvedAudio>> {
        let player = self.premium.player().await?;
        let mut fields = serde_json::Map::new();
        fields.insert("videoId".into(), video_id.into());
        fields.insert(
            "playbackContext".into(),
            serde_json::json!({
                "contentPlaybackContext": { "signatureTimestamp": player.signature_timestamp() }
            }),
        );
        let json = self.ytm_authed_post("player", fields).await?;

        let format = best_aac_format(&json, |f| {
            f["signatureCipher"].is_string()
                && f["bitrate"].as_u64().unwrap_or(0) >= PREMIUM_MIN_BITRATE
        });
        let Some((format, cipher)) = format.and_then(|f| Some((f, f["signatureCipher"].as_str()?)))
        else {
            return Ok(None);
        };

        let stream = match player.decipher(cipher).await {
            Ok(url) => resolved_from_format(&json, format, url, YTM_UA),
            Err(e) => {
                self.forget_player().await;
                return Err(e);
            }
        };
        if !probe_stream_url(&stream.url, &stream.user_agent, stream.content_length).await {
            self.forget_player().await;
            return Err(anyhow!("YouTube rechazó la URL descifrada"));
        }
        Ok(Some(stream))
    }

    /// El reproductor guardado pudo quedar viejo: el próximo intento baja el actual.
    async fn forget_player(&self) {
        *self.premium.player.lock().await = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accounts_without_premium_stop_being_asked_for_a_while() {
        let now = Instant::now();
        let mut a = Availability::default();
        a.absent(now);
        a.absent(now);
        assert!(a.should_try(now));
        a.absent(now);
        assert!(!a.should_try(now));
        assert!(a.should_try(now + PAUSE_AFTER_MISSES));
    }

    #[test]
    fn premium_accounts_tolerate_songs_without_high_quality() {
        let now = Instant::now();
        let mut a = Availability::default();
        a.found();
        for _ in 0..10 {
            a.absent(now);
        }
        assert!(a.should_try(now));
    }

    #[test]
    fn repeated_errors_pause_even_premium_accounts() {
        let now = Instant::now();
        let mut a = Availability::default();
        a.found();
        for _ in 0..MAX_MISSES {
            a.failed(now);
        }
        assert!(!a.should_try(now));
    }
}
