//! Descarga de portadas de discos.

use std::io::Cursor;
use std::time::Duration;

use anyhow::{Context, Result};
use image::{ImageReader, Limits, RgbImage};

use crate::http;

/// Lado pedido a YouTube: alcanza de sobra para dibujarla con caracteres.
const COVER_SIZE: u32 = 256;
const MAX_SOURCE_SIDE: u32 = 4096;

pub async fn fetch_cover(url: &str) -> Result<RgbImage> {
    let bytes = http::client()
        .get(sized_url(url))
        .timeout(Duration::from_secs(10))
        .send()
        .await
        .and_then(|res| res.error_for_status())
        .map_err(http::redact)?
        .bytes()
        .await
        .map_err(http::redact)?;

    tokio::task::spawn_blocking(move || {
        let mut limits = Limits::default();
        limits.max_image_width = Some(MAX_SOURCE_SIDE);
        limits.max_image_height = Some(MAX_SOURCE_SIDE);
        let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
        reader.limits(limits);
        let image = reader.decode().context("Portada en un formato inesperado")?;
        Ok(image.into_rgb8())
    })
    .await?
}

/// Las portadas de `googleusercontent.com` llevan el tamaño al final de la URL (`=w120-h120-l90-rj`).
fn sized_url(url: &str) -> String {
    match url.rsplit_once('=') {
        Some((base, size)) if size.starts_with('w') && url.contains(".googleusercontent.com/") => {
            format!("{base}=w{COVER_SIZE}-h{COVER_SIZE}-l90-rj")
        }
        _ => url.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_resizable_urls_are_changed() {
        assert_eq!(
            sized_url("https://lh3.googleusercontent.com/abc=w120-h120-l90-rj"),
            "https://lh3.googleusercontent.com/abc=w256-h256-l90-rj"
        );
        let video = "https://i.ytimg.com/vi/abc/sddefault.jpg?sqp=wxyz";
        assert_eq!(sized_url(video), video);
    }
}
