use super::{LyricFormat, LyricVariant, LyricVariantKind};
use super::fetcher::{
    LyricsMetadata, LyricsProvider, LyricsQuery, LyricsResponse, LyricsSearchResult,
};
use anyhow::{Context, Result};
use async_trait::async_trait;
use music_search_rs::{LyricVo, MusicApi, NetEaseMusicApi, QQMusicApi, SearchType};
use std::time::Duration;

/// Build a response from a provider's lyric payload.
///
/// The original lyrics become the main content; translation and romanization are
/// attached as variants. If the original is missing, the first available companion
/// text is promoted to the content instead.
fn build_response(
    source: &str,
    url: String,
    copyright: &str,
    lyric_data: LyricVo,
) -> Result<LyricsResponse> {
    let non_empty = |text: Option<String>| text.filter(|t| !t.trim().is_empty());
    let mut companions = [
        (LyricVariantKind::Translation, non_empty(lyric_data.translate_lyric)),
        (LyricVariantKind::Romanization, non_empty(lyric_data.transliteration_lyric)),
    ];

    let content = match non_empty(lyric_data.lyric) {
        Some(content) => content,
        None => companions
            .iter_mut()
            .find_map(|(_, text)| text.take())
            .context("No lyrics content available")?,
    };

    let variants = companions
        .into_iter()
        .filter_map(|(kind, text)| {
            let content = text?;
            Some(LyricVariant {
                kind,
                format: LyricFormat::detect_from_content(&content),
                content,
            })
        })
        .collect();

    Ok(LyricsResponse {
        format: LyricFormat::detect_from_content(&content),
        content,
        language: None,
        source: source.to_string(),
        url: Some(url),
        metadata: LyricsMetadata {
            contributor: None,
            source_updated_at: None,
            copyright: Some(copyright.to_string()),
            notes: None,
        },
        variants,
    })
}

/// Provider for NetEase Cloud Music (网易云音乐)
pub struct NetEaseLyricsProvider {
    api: NetEaseMusicApi,
}

impl NetEaseLyricsProvider {
    pub fn new(cookie: Option<String>) -> Result<Self> {
        let api =
            NetEaseMusicApi::new(cookie).context("Failed to create NetEase Music API client")?;
        Ok(Self { api })
    }
}

#[async_trait]
impl LyricsProvider for NetEaseLyricsProvider {
    fn name(&self) -> &str {
        "netease"
    }

    fn supports_synced(&self) -> bool {
        true // NetEase supports LRC format
    }

    fn requires_auth(&self) -> bool {
        false // Can work without authentication, but some features require it
    }

    async fn search(&self, query: &LyricsQuery) -> Result<Vec<LyricsSearchResult>> {
        // Build search query from title and artist
        let search_query = if let Some(artist) = &query.artist {
            format!("{} {}", query.title, artist)
        } else {
            query.title.clone()
        };

        tracing::debug!("NetEase search query: {}", search_query);

        let result = self.api.search(&search_query, SearchType::SongId).await?;

        if !result.success {
            let error_msg = result
                .error_msg
                .unwrap_or_else(|| "Search failed".to_string());
            anyhow::bail!("NetEase search failed: {}", error_msg);
        }

        let search_data = result.data.context("No search data returned")?;

        let results: Vec<LyricsSearchResult> = search_data
            .song_vos
            .into_iter()
            .map(|song| {
                // Calculate confidence based on title and artist match
                let mut confidence: f32 = 0.5; // Base confidence

                // Increase confidence for title match
                if song
                    .title
                    .to_lowercase()
                    .contains(&query.title.to_lowercase())
                {
                    confidence += 0.3;
                }

                // Increase confidence for artist match
                if let Some(query_artist) = &query.artist {
                    for artist in &song.author_name {
                        if artist.to_lowercase().contains(&query_artist.to_lowercase()) {
                            confidence += 0.2;
                            break;
                        }
                    }
                }

                LyricsSearchResult {
                    id: song.display_id,
                    title: song.title,
                    artist: song.author_name.join(", "),
                    album: Some(song.album_name),
                    duration: Some(Duration::from_millis(song.duration as u64)),
                    confidence: confidence.min(1.0_f32),
                }
            })
            .collect();

        tracing::debug!("NetEase found {} results", results.len());
        Ok(results)
    }

    async fn fetch(&self, result_id: &str) -> Result<LyricsResponse> {
        tracing::debug!("Fetching NetEase lyrics for ID: {}", result_id);

        // Use the MusicApi trait method which returns ResultVo<LyricVo>
        let result: music_search_rs::ResultVo<music_search_rs::LyricVo> =
            <NetEaseMusicApi as MusicApi>::get_lyric(&self.api, "", result_id, false).await?;

        if !result.success {
            let error_msg = result
                .error_msg
                .unwrap_or_else(|| "Lyrics fetch failed".to_string());
            anyhow::bail!("Failed to fetch NetEase lyrics: {}", error_msg);
        }

        let lyric_data = result.data.context("No lyrics data returned")?;

        build_response(
            "netease",
            format!("https://music.163.com/#/song?id={}", result_id),
            "NetEase Cloud Music",
            lyric_data,
        )
    }
}

/// Provider for QQ Music (QQ音乐)
pub struct QQMusicLyricsProvider {
    api: QQMusicApi,
}

impl QQMusicLyricsProvider {
    pub fn new(cookie: Option<String>) -> Result<Self> {
        let api = QQMusicApi::new(cookie).context("Failed to create QQ Music API client")?;
        Ok(Self { api })
    }
}

#[async_trait]
impl LyricsProvider for QQMusicLyricsProvider {
    fn name(&self) -> &str {
        "qqmusic"
    }

    fn supports_synced(&self) -> bool {
        true // QQ Music supports LRC format
    }

    fn requires_auth(&self) -> bool {
        false
    }

    async fn search(&self, query: &LyricsQuery) -> Result<Vec<LyricsSearchResult>> {
        // Build search query from title and artist
        let search_query = if let Some(artist) = &query.artist {
            format!("{} {}", query.title, artist)
        } else {
            query.title.clone()
        };

        tracing::debug!("QQMusic search query: {}", search_query);

        let result = self.api.search(&search_query, SearchType::SongId).await?;

        if !result.success {
            let error_msg = result
                .error_msg
                .unwrap_or_else(|| "Search failed".to_string());
            anyhow::bail!("QQMusic search failed: {}", error_msg);
        }

        let search_data = result.data.context("No search data returned")?;

        let results: Vec<LyricsSearchResult> = search_data
            .song_vos
            .into_iter()
            .map(|song| {
                // Calculate confidence based on title and artist match
                let mut confidence: f32 = 0.5; // Base confidence

                // Increase confidence for title match
                if song
                    .title
                    .to_lowercase()
                    .contains(&query.title.to_lowercase())
                {
                    confidence += 0.3;
                }

                // Increase confidence for artist match
                if let Some(query_artist) = &query.artist {
                    for artist in &song.author_name {
                        if artist.to_lowercase().contains(&query_artist.to_lowercase()) {
                            confidence += 0.2;
                            break;
                        }
                    }
                }

                LyricsSearchResult {
                    id: song.display_id,
                    title: song.title,
                    artist: song.author_name.join(", "),
                    album: Some(song.album_name),
                    duration: Some(Duration::from_millis(song.duration as u64)),
                    confidence: confidence.min(1.0_f32),
                }
            })
            .collect();

        tracing::debug!("QQMusic found {} results", results.len());
        Ok(results)
    }

    async fn fetch(&self, result_id: &str) -> Result<LyricsResponse> {
        tracing::debug!("Fetching QQMusic lyrics for ID: {}", result_id);

        // Use the MusicApi trait method which returns ResultVo<LyricVo>
        let result: music_search_rs::ResultVo<music_search_rs::LyricVo> =
            <QQMusicApi as MusicApi>::get_lyric(&self.api, result_id, "", false).await?;

        if !result.success {
            let error_msg = result
                .error_msg
                .unwrap_or_else(|| "Lyrics fetch failed".to_string());
            anyhow::bail!("Failed to fetch QQMusic lyrics: {}", error_msg);
        }

        let lyric_data = result.data.context("No lyrics data returned")?;

        build_response(
            "qqmusic",
            format!("https://y.qq.com/n/ryqq/songDetail/{}", result_id),
            "QQ Music",
            lyric_data,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use music_search_rs::SearchSource;

    fn lyric_vo(lyric: Option<&str>, trans: Option<&str>, roma: Option<&str>) -> LyricVo {
        LyricVo {
            search_source: SearchSource::QQMusic,
            lyric: lyric.map(String::from),
            translate_lyric: trans.map(String::from),
            transliteration_lyric: roma.map(String::from),
        }
    }

    #[test]
    fn original_with_companions_become_variants() {
        let response = build_response(
            "qqmusic",
            "u".into(),
            "c",
            lyric_vo(
                Some("[0,500]a(0,500)"),
                Some("[00:00.00]translated"),
                Some("[0,500]a (0,250)b (250,250)"),
            ),
        )
        .unwrap();

        assert_eq!(response.content, "[0,500]a(0,500)");
        assert_eq!(response.format, LyricFormat::LrcWord);
        assert_eq!(response.variants.len(), 2);
        assert_eq!(response.variants[0].kind, LyricVariantKind::Translation);
        assert_eq!(response.variants[0].format, LyricFormat::Lrc);
        assert_eq!(response.variants[1].kind, LyricVariantKind::Romanization);
        assert_eq!(response.variants[1].format, LyricFormat::LrcWord);
    }

    #[test]
    fn missing_original_promotes_companion_without_duplicating_it() {
        let response = build_response(
            "netease",
            "u".into(),
            "c",
            lyric_vo(Some("  "), Some("[00:00.00]translated"), Some("[00:00.00]roma")),
        )
        .unwrap();

        assert_eq!(response.content, "[00:00.00]translated");
        assert_eq!(response.variants.len(), 1);
        assert_eq!(response.variants[0].kind, LyricVariantKind::Romanization);
    }

    #[test]
    fn no_text_at_all_is_an_error() {
        assert!(build_response("qqmusic", "u".into(), "c", lyric_vo(None, Some(""), None)).is_err());
    }
}
