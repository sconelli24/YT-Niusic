//! Página de un artista: sus canciones más escuchadas, el acceso a todas ellas y su discografía.

use super::{Tab, TuiApp};
use crate::ytm::{AlbumSummary, ArtistDetail, Track};

const TOP_TRACKS_SHOWN: usize = 5;

/// Fila de la página, con su número dentro de la sección.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ArtistRow<'a> {
    Track(usize, &'a Track),
    /// Playlist con todas las canciones del artista.
    AllSongs(&'a str),
    Album(usize, &'a AlbumSummary),
}

pub(super) fn artist_rows(artist: &ArtistDetail) -> Vec<ArtistRow<'_>> {
    let tracks = artist.top_tracks.iter().take(TOP_TRACKS_SHOWN).enumerate();
    let albums = artist.albums.iter().enumerate();
    tracks
        .map(|(i, t)| ArtistRow::Track(i + 1, t))
        .chain(artist.songs_playlist_id.as_deref().map(ArtistRow::AllSongs))
        .chain(albums.map(|(i, a)| ArtistRow::Album(i + 1, a)))
        .collect()
}

impl TuiApp {
    /// Artista abierto, si es lo que se está viendo.
    pub(super) fn visible_artist(&self) -> Option<&ArtistDetail> {
        self.selected_artist
            .as_ref()
            .filter(|_| self.tab == Tab::Artists && self.selected_album.is_none())
    }

    pub(super) fn activate_artist_row(&mut self, idx: usize) {
        let Some(artist) = self.visible_artist() else {
            return;
        };
        match artist_rows(artist).get(idx) {
            Some(ArtistRow::Track(..)) => {
                let (tracks, playlist) =
                    (artist.top_tracks.clone(), artist.songs_playlist_id.clone());
                let effects = self.player.play_list(tracks, idx, playlist);
                self.run_effects(effects);
            }
            Some(ArtistRow::AllSongs(id)) => {
                let id = id.to_string();
                self.open_playlist(id);
            }
            Some(ArtistRow::Album(_, album)) => {
                let id = album.id.clone();
                self.open_album(id);
            }
            None => {}
        }
    }

    /// Vuelve un nivel atrás (disco → artista → resultados) dejando el cursor donde estaba.
    pub(super) fn go_back(&mut self) {
        let row = if let Some(closed) = self.selected_album.take() {
            self.visible_artist().and_then(|artist| {
                artist_rows(artist).iter().position(|row| match row {
                    ArtistRow::Album(_, album) => album.id == closed.summary.id,
                    ArtistRow::AllSongs(id) => *id == closed.summary.id,
                    ArtistRow::Track(..) => false,
                })
            })
        } else if self.visible_artist().is_some() {
            let closed = self.selected_artist.take();
            self.artists
                .iter()
                .position(|a| closed.as_ref().is_some_and(|c| c.id == a.id))
        } else {
            return;
        };
        self.catalog_state.select(Some(row.unwrap_or(0)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn artist(tracks: usize, albums: usize) -> ArtistDetail {
        ArtistDetail {
            id: "UC1".into(),
            name: "Artist".into(),
            top_tracks: (0..tracks)
                .map(|i| Track {
                    id: format!("t{i}"),
                    title: String::new(),
                    artist: String::new(),
                    album: None,
                    duration_secs: None,
                    cover_url: None,
                })
                .collect(),
            songs_playlist_id: Some("PL1".into()),
            albums: (0..albums)
                .map(|i| AlbumSummary {
                    id: format!("a{i}"),
                    title: String::new(),
                    artist: String::new(),
                    year: None,
                    album_type: String::new(),
                    cover_url: None,
                })
                .collect(),
        }
    }

    #[test]
    fn long_track_lists_leave_albums_within_reach() {
        let artist = artist(25, 2);
        let rows = artist_rows(&artist);
        assert_eq!(rows.len(), TOP_TRACKS_SHOWN + 1 + 2);
        assert_eq!(rows[4], ArtistRow::Track(5, &artist.top_tracks[4]));
        assert_eq!(rows[5], ArtistRow::AllSongs("PL1"));
        assert_eq!(rows[6], ArtistRow::Album(1, &artist.albums[0]));
    }

    #[test]
    fn artists_without_songs_only_list_albums() {
        let mut artist = artist(0, 1);
        artist.songs_playlist_id = None;
        assert_eq!(
            artist_rows(&artist),
            [ArtistRow::Album(1, &artist.albums[0])]
        );
    }
}
