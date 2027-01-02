//! Historial de YouTube Music.
//!
//! Se lee sin RustyPipe porque la 0.11.4 entra en pánico al convertir los títulos de sección ("This
//! week", "Last week") en fechas cuando la semana ISO cae en otro año, como los primeros días de 2027.
//! Aquí esas fechas no hacen falta.

use anyhow::{Result, anyhow};
use serde_json::{Value, json};

use super::{Track, YtmClient};

const UNKNOWN_ARTIST: &str = "Artista desconocido";

impl YtmClient {
    /// Obtiene el historial reciente de YouTube Music de la cuenta vinculada (requiere cookies).
    pub async fn get_history(&self) -> Result<Vec<Track>> {
        let mut fields = serde_json::Map::new();
        fields.insert("browseId".into(), json!("FEmusic_history"));
        let response = self.ytm_authed_post("browse", fields).await?;
        parse_history(&response)
            .ok_or_else(|| anyhow!("YouTube Music devolvió el historial en un formato desconocido"))
    }
}

fn parse_history(response: &Value) -> Option<Vec<Track>> {
    let sections = response
        .pointer("/contents/singleColumnBrowseResultsRenderer/tabs/0/tabRenderer/content/sectionListRenderer/contents")
        .or_else(|| {
            response.pointer("/contents/twoColumnBrowseResultsRenderer/secondaryContents/sectionListRenderer/contents")
        })?
        .as_array()?;

    Some(
        sections
            .iter()
            .filter_map(|section| section.pointer("/musicShelfRenderer/contents")?.as_array())
            .flatten()
            .filter_map(|row| parse_track(row.get("musicResponsiveListItemRenderer")?))
            .collect(),
    )
}

fn parse_track(row: &Value) -> Option<Track> {
    let title_runs = column_runs(row, "flex", 0);
    let id = row
        .pointer("/playlistItemData/videoId")
        .or_else(|| title_runs.first()?.pointer("/navigationEndpoint/watchEndpoint/videoId"))?
        .as_str()?;
    let title: String = title_runs.iter().filter_map(run_text).collect();

    // Los textos sin enlace en posiciones impares son separadores (", ", " & ")
    let artist = column_runs(row, "flex", 1)
        .iter()
        .enumerate()
        .filter(|(i, run)| i % 2 == 0 || run.get("navigationEndpoint").is_some())
        .filter_map(|(_, run)| run_text(run))
        .collect::<Vec<_>>()
        .join(", ");

    let album = column_runs(row, "flex", 2)
        .iter()
        .find(|run| run.pointer("/navigationEndpoint/browseEndpoint").is_some())
        .and_then(run_text);

    let cover_url = row
        .pointer("/thumbnail/musicThumbnailRenderer/thumbnail/thumbnails")
        .and_then(Value::as_array)
        .and_then(|thumbs| thumbs.iter().max_by_key(|t| t["width"].as_u64()))
        .and_then(|thumb| thumb["url"].as_str());

    Some(Track {
        id: id.to_string(),
        title,
        artist: if artist.is_empty() { UNKNOWN_ARTIST.to_string() } else { artist },
        album: album.map(str::to_string),
        duration_secs: column_runs(row, "fixed", 0)
            .first()
            .and_then(run_text)
            .and_then(parse_duration),
        cover_url: cover_url.map(str::to_string),
    })
}

/// Textos de una columna; `kind` es `flex` o `fixed`.
fn column_runs<'a>(row: &'a Value, kind: &str, index: usize) -> &'a [Value] {
    row.pointer(&format!(
        "/{kind}Columns/{index}/musicResponsiveListItem{}ColumnRenderer/text/runs",
        if kind == "flex" { "Flex" } else { "Fixed" }
    ))
    .and_then(Value::as_array)
    .map_or(&[], Vec::as_slice)
}

fn run_text(run: &Value) -> Option<&str> {
    run["text"].as_str()
}

/// Convierte `3:45` o `1:02:03` en segundos.
fn parse_duration(text: &str) -> Option<u32> {
    text.split(':').try_fold(0u32, |total, part| {
        total.checked_mul(60)?.checked_add(part.trim().parse().ok()?)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flex(runs: Value) -> Value {
        json!({ "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": runs } } })
    }

    fn link(text: &str) -> Value {
        json!({ "text": text, "navigationEndpoint": { "browseEndpoint": { "browseId": "x" } } })
    }

    fn history(sections: Value) -> Value {
        json!({ "contents": { "singleColumnBrowseResultsRenderer": { "tabs": [
            { "tabRenderer": { "content": { "sectionListRenderer": { "contents": sections } } } }
        ] } } })
    }

    #[test]
    fn reads_tracks_from_every_section() {
        let full = json!({ "musicResponsiveListItemRenderer": {
            "playlistItemData": { "videoId": "id1" },
            "flexColumns": [
                flex(json!([{ "text": "Song" }])),
                flex(json!([link("A"), { "text": ", " }, link("B"), { "text": " & " }, link("C")])),
                flex(json!([link("Album")])),
            ],
            "fixedColumns": [{ "musicResponsiveListItemFixedColumnRenderer": {
                "text": { "runs": [{ "text": "1:02:03" }] }
            } }],
            "thumbnail": { "musicThumbnailRenderer": { "thumbnail": { "thumbnails": [
                { "url": "small", "width": 60 }, { "url": "large", "width": 120 }
            ] } } }
        } });
        let minimal = json!({ "musicResponsiveListItemRenderer": {
            "flexColumns": [flex(json!([{
                "text": "Video",
                "navigationEndpoint": { "watchEndpoint": { "videoId": "id2" } }
            }]))]
        } });
        let response = history(json!([
            { "musicShelfRenderer": { "title": { "runs": [{ "text": "This week" }] }, "contents": [full] } },
            { "itemSectionRenderer": {} },
            { "musicShelfRenderer": { "title": { "runs": [{ "text": "Last week" }] }, "contents": [minimal] } },
        ]));

        assert_eq!(
            parse_history(&response).unwrap(),
            [
                Track {
                    id: "id1".into(),
                    title: "Song".into(),
                    artist: "A, B, C".into(),
                    album: Some("Album".into()),
                    duration_secs: Some(3723),
                    cover_url: Some("large".into()),
                },
                Track {
                    id: "id2".into(),
                    title: "Video".into(),
                    artist: UNKNOWN_ARTIST.into(),
                    album: None,
                    duration_secs: None,
                    cover_url: None,
                },
            ]
        );
    }

    #[test]
    fn tells_an_empty_history_from_an_unknown_format() {
        assert_eq!(parse_history(&history(json!([]))), Some(Vec::new()));
        assert_eq!(parse_history(&json!({ "contents": {} })), None);
    }
}
