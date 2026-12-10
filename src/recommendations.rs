use chrono::NaiveDate;

use crate::library::Track;

pub const DAILY_RECOMMENDATION_COUNT: usize = 32;

/// Picks `count` tracks for `date` by ranking every track on `md5(date:id)`.
///
/// The result only depends on the date and the set of track IDs, so it is
/// stable across requests and restarts without being persisted, and does not
/// depend on library scan order.
pub fn pick_daily_tracks(tracks: &[Track], date: NaiveDate, count: usize) -> Vec<Track> {
    let mut ranked: Vec<&Track> = tracks.iter().collect();
    ranked.sort_by_cached_key(|track| md5::compute(format!("{date}:{}", track.id)).0);
    ranked.into_iter().take(count).cloned().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn track(id: usize) -> Track {
        Track {
            id: format!("track-{id}"),
            path: format!("/music/{id}.flac").into(),
            title: None,
            artist: None,
            album: None,
            album_artist: None,
            genre: None,
            year: None,
            track_number: None,
            disc_number: None,
            composer: None,
            comment: None,
            duration_secs: None,
            file_size: 0,
            has_cover: false,
            has_lyrics: false,
            play_count: 0,
            custom_fields: HashMap::new(),
        }
    }

    fn ids(tracks: &[Track]) -> Vec<&str> {
        tracks.iter().map(|t| t.id.as_str()).collect()
    }

    fn date(s: &str) -> NaiveDate {
        s.parse().unwrap()
    }

    #[test]
    fn same_day_is_stable_regardless_of_library_order() {
        let tracks: Vec<Track> = (0..100).map(track).collect();
        let mut reversed = tracks.clone();
        reversed.reverse();

        let a = pick_daily_tracks(&tracks, date("2026-12-10"), 32);
        let b = pick_daily_tracks(&reversed, date("2026-12-10"), 32);

        assert_eq!(a.len(), 32);
        assert_eq!(ids(&a), ids(&b));
    }

    #[test]
    fn different_days_pick_different_tracks() {
        let tracks: Vec<Track> = (0..100).map(track).collect();

        let a = pick_daily_tracks(&tracks, date("2026-12-10"), 32);
        let b = pick_daily_tracks(&tracks, date("2026-12-11"), 32);

        assert_ne!(ids(&a), ids(&b));
    }

    #[test]
    fn picks_unique_tracks_and_handles_small_libraries() {
        let tracks: Vec<Track> = (0..10).map(track).collect();

        let picked = pick_daily_tracks(&tracks, date("2026-12-10"), 32);
        let mut unique = ids(&picked);
        unique.sort();
        unique.dedup();

        assert_eq!(picked.len(), 10);
        assert_eq!(unique.len(), 10);
        assert!(pick_daily_tracks(&[], date("2026-12-10"), 32).is_empty());
    }
}
