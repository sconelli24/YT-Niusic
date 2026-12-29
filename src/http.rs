//! Cliente HTTP compartido por toda la app.
//!
//! Reutilizar un único cliente mantiene vivas las conexiones TLS entre peticiones; cada llamada
//! define su propio `User-Agent` y `timeout`.

use std::sync::OnceLock;
use std::time::Duration;

use stream_download::http::reqwest::{Client, Error};

pub fn client() -> &'static Client {
    static CLIENT: OnceLock<Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        Client::builder()
            .connect_timeout(Duration::from_secs(8))
            .build()
            .unwrap_or_default()
    })
}

/// Quita la URL de un error de red: las de `googlevideo.com` van firmadas e incluyen la IP del
/// usuario, así que no deben llegar a la interfaz ni a los logs.
pub fn redact(err: Error) -> Error {
    err.without_url()
}
