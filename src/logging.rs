//! Registro de diagnóstico en `<data_dir>/logs/yt-niusic.log`.

use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use tracing::level_filters::LevelFilter;
use tracing_subscriber::filter::Targets;
use tracing_subscriber::fmt;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

const LOG_FILE: &str = "yt-niusic.log";
const MAX_LOG_BYTES: u64 = 1024 * 1024;

pub fn log_path(data_dir: &Path) -> PathBuf {
    data_dir.join("logs").join(LOG_FILE)
}

/// Activa el log en archivo. Solo registra eventos propios: los spans de RustyPipe incluyen los
/// argumentos de sus llamadas (cookies, búsquedas) y no deben terminar en disco.
pub fn init(data_dir: &Path) -> std::io::Result<()> {
    let path = log_path(data_dir);
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    rotate_if_large(&path, MAX_LOG_BYTES);

    let file = OpenOptions::new().create(true).append(true).open(&path)?;
    let layer = fmt::layer().with_ansi(false).with_writer(Mutex::new(file));
    let _ = tracing_subscriber::registry()
        .with(Targets::new().with_target("yt_niusic", LevelFilter::DEBUG))
        .with(layer)
        .try_init();

    // La pantalla alternativa de la terminal se traga el mensaje de un panic; lo dejamos en el log.
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        tracing::error!("{info}");
        // Un panic en una tarea de fondo no cierra la app: imprimirlo ensuciaría la interfaz.
        if std::thread::current().name() == Some("main") {
            default_hook(info);
        }
    }));
    Ok(())
}

fn rotate_if_large(path: &Path, max_bytes: u64) {
    if fs::metadata(path).is_ok_and(|m| m.len() > max_bytes) {
        let _ = fs::rename(path, path.with_extension("log.old"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotates_only_when_over_the_limit() {
        let dir = std::env::temp_dir().join("yt_niusic_log_rotation_test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(LOG_FILE);
        fs::write(&path, b"0123456789").unwrap();

        rotate_if_large(&path, 10);
        assert!(path.exists());

        rotate_if_large(&path, 9);
        assert!(!path.exists());
        assert!(path.with_extension("log.old").exists());

        let _ = fs::remove_dir_all(&dir);
    }
}
