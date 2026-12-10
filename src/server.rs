use axum::{
    Json, Router,
    body::Body,
    extract::{DefaultBodyLimit, Multipart, Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use std::collections::HashSet;
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio_util::io::ReaderStream;

/// Maximum upload size for cover art (10 MB)
const MAX_COVER_SIZE: usize = 10 * 1024 * 1024;
/// Maximum upload size for lyrics (1 MB)
const MAX_LYRICS_SIZE: usize = 1024 * 1024;
use tower_http::cors::CorsLayer;
use tower_http::services::ServeDir;
use tower_http::trace::TraceLayer;

use crate::favorites::{FavoriteArtist, FavoritesDatabase};
use crate::library::{Album, Artist, LibraryStats, MusicLibrary, Track, TrackMetadataUpdate};
use crate::lyrics::fetcher::LyricsProvider as LyricsProviderTrait;
use crate::lyrics::fetcher::{
    LyricsQuery, LyricsResponse, LyricsSearchResult as FetcherSearchResult,
};
use crate::lyrics::music_search_provider::{NetEaseLyricsProvider, QQMusicLyricsProvider};
use crate::lyrics::{Lyric, LyricDatabase, LyricFormat, LyricUpload};
use crate::playlist::{Playlist, PlaylistCreate, PlaylistDatabase, PlaylistUpdate};
use crate::recommendations::{DAILY_RECOMMENDATION_COUNT, pick_daily_tracks};
use crate::stats::StatsDatabase;

#[derive(Clone)]
pub struct AppState {
    pub library: MusicLibrary,
    pub lyrics_db: LyricDatabase,
    pub playlist_db: PlaylistDatabase,
    pub stats_db: StatsDatabase,
    pub favorites_db: FavoritesDatabase,
    pub netease_provider: Option<std::sync::Arc<NetEaseLyricsProvider>>,
    pub qqmusic_provider: Option<std::sync::Arc<QQMusicLyricsProvider>>,
}

pub fn create_router(
    library: MusicLibrary,
    lyrics_db: LyricDatabase,
    playlist_db: PlaylistDatabase,
    stats_db: StatsDatabase,
    favorites_db: FavoritesDatabase,
) -> Router {
    // Initialize lyrics providers
    let netease_provider = NetEaseLyricsProvider::new(None)
        .map(|p| std::sync::Arc::new(p))
        .ok();
    let qqmusic_provider = QQMusicLyricsProvider::new(None)
        .map(|p| std::sync::Arc::new(p))
        .ok();

    if netease_provider.is_none() {
        tracing::warn!("Failed to initialize NetEase lyrics provider");
    }
    if qqmusic_provider.is_none() {
        tracing::warn!("Failed to initialize QQ Music lyrics provider");
    }

    let state = AppState {
        library,
        lyrics_db,
        playlist_db,
        stats_db,
        favorites_db,
        netease_provider,
        qqmusic_provider,
    };

    // Serve static files
    let static_service = ServeDir::new("static");
    let legacy_static_service = ServeDir::new("static-legacy");

    Router::new()
        .route("/", get(root))
        .route("/tracks", get(list_tracks))
        .route("/tracks/:id", get(get_track).put(update_track))
        .route(
            "/tracks/:id/play",
            axum::routing::post(increment_play_count),
        )
        .route("/stream/:id", get(stream_track))
        .route(
            "/cover/:id",
            get(get_cover)
                .post(upload_cover)
                .delete(delete_cover)
                .layer(DefaultBodyLimit::max(MAX_COVER_SIZE)),
        )
        .route(
            "/lyrics/:id",
            get(get_lyrics)
                .put(upload_lyrics)
                .delete(delete_lyrics)
                .layer(DefaultBodyLimit::max(MAX_LYRICS_SIZE)),
        )
        .route("/lyrics/search", get(search_lyrics))
        .route(
            "/lyrics/fetch/:provider/:song_id",
            get(fetch_lyrics_from_provider),
        )
        .route("/albums", get(list_albums))
        .route("/albums/:name", get(get_album))
        .route("/artists", get(list_artists))
        .route("/artists/:name", get(get_artist))
        .route("/recommendations/daily", get(get_daily_recommendations))
        .route("/stats", get(get_stats))
        .route("/stats/monthly-top-tracks", get(get_monthly_top_tracks))
        .route(
            "/favorites/artists",
            get(list_favorite_artists),
        )
        .route(
            "/favorites/artists/:name",
            axum::routing::put(add_favorite_artist).delete(remove_favorite_artist),
        )
        .route("/playlists", get(list_playlists).post(create_playlist))
        .route(
            "/playlists/:id",
            get(get_playlist)
                .put(update_playlist)
                .delete(delete_playlist),
        )
        .route(
            "/playlists/:id/tracks/:track_id",
            axum::routing::post(add_track_to_playlist).delete(remove_track_from_playlist),
        )
        .nest_service("/web", static_service)
        .nest_service("/web-legacy", legacy_static_service)
        .layer(TraceLayer::new_for_http())
        .layer(CorsLayer::permissive())
        .with_state(state)
}

/// Root endpoint
async fn root() -> &'static str {
    "Music Station API v0.1.0"
}

/// List all tracks
async fn list_tracks(State(state): State<AppState>) -> Json<Vec<Track>> {
    tracing::debug!("Fetching all tracks");
    let tracks = state.library.get_tracks().await;
    tracing::debug!("Returning {} tracks", tracks.len());
    Json(tracks)
}

/// Get a specific track by ID
async fn get_track(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Track>, StatusCode> {
    tracing::debug!("Fetching track with id: {}", id);
    let result = state
        .library
        .get_track(&id)
        .await
        .map(Json)
        .ok_or(StatusCode::NOT_FOUND);

    if result.is_ok() {
        tracing::debug!("Track {} found", id);
    } else {
        tracing::warn!("Track {} not found", id);
    }

    result
}

/// Increment play count for a track
async fn increment_play_count(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<u64>, StatusCode> {
    tracing::debug!("Incrementing play count for track: {}", id);

    // Check if track exists
    if state.library.get_track(&id).await.is_none() {
        return Err(StatusCode::NOT_FOUND);
    }

    let count = state
        .stats_db
        .increment_play_count(&id)
        .await
        .map_err(|e| {
            tracing::error!("Failed to increment play count: {}", e);
            StatusCode::INTERNAL_SERVER_ERROR
        })?;

    // Update in-memory library
    state.library.update_track_play_count(&id, count).await;

    Ok(Json(count))
}

/// Stream a track by ID with HTTP Range support
async fn stream_track(
    State(state): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, StatusCode> {
    tracing::debug!("Streaming track with id: {}", id);
    let track = state
        .library
        .get_track(&id)
        .await
        .ok_or(StatusCode::NOT_FOUND)?;

    tracing::debug!("Streaming file: {}", track.path.display());

    // Determine content type based on file extension
    let content_type = match track.path.extension().and_then(|s| s.to_str()) {
        Some("flac") => "audio/flac",
        Some("mp3") => "audio/mpeg",
        Some("ogg") => "audio/ogg",
        Some("m4a") => "audio/mp4",
        _ => "application/octet-stream",
    };

    // Get file metadata
    let file_metadata = tokio::fs::metadata(&track.path)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let file_size = file_metadata.len();

    // Parse Range header
    let range_header = headers.get(header::RANGE);

    if let Some(range_value) = range_header {
        // Parse range: "bytes=start-end"
        if let Ok(range_str) = range_value.to_str() {
            if let Some(range) = parse_range(range_str, file_size) {
                return stream_range(&track.path, range.0, range.1, file_size, content_type).await;
            }
        }
    }

    // No range or invalid range - stream entire file
    let file = tokio::fs::File::open(&track.path)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    let stream = ReaderStream::new(file);
    let body = Body::from_stream(stream);

    tracing::debug!("Streaming {} bytes for track {}", file_size, id);

    // Return the file as a streaming response
    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, content_type.to_string()),
            (header::CONTENT_LENGTH, file_size.to_string()),
            (header::ACCEPT_RANGES, "bytes".to_string()),
            (
                header::CONTENT_DISPOSITION,
                format!(
                    "inline; filename=\"{}\"",
                    track.path.file_name().unwrap().to_string_lossy()
                ),
            ),
        ],
        body,
    )
        .into_response())
}

/// Parse Range header value
/// Returns (start, end) tuple if valid
fn parse_range(range_str: &str, file_size: u64) -> Option<(u64, u64)> {
    // Expected format: "bytes=start-end" or "bytes=start-" or "bytes=-end"
    if !range_str.starts_with("bytes=") {
        return None;
    }

    let range_part = &range_str[6..]; // Skip "bytes="
    let parts: Vec<&str> = range_part.split('-').collect();

    if parts.len() != 2 {
        return None;
    }

    let start_str = parts[0].trim();
    let end_str = parts[1].trim();

    match (start_str.is_empty(), end_str.is_empty()) {
        (false, false) => {
            // "bytes=start-end"
            let start = start_str.parse::<u64>().ok()?;
            let end = end_str.parse::<u64>().ok()?;
            if start > end || start >= file_size {
                return None;
            }
            Some((start, end.min(file_size - 1)))
        }
        (false, true) => {
            // "bytes=start-" (from start to end of file)
            let start = start_str.parse::<u64>().ok()?;
            if start >= file_size {
                return None;
            }
            Some((start, file_size - 1))
        }
        (true, false) => {
            // "bytes=-end" (last N bytes)
            let suffix_length = end_str.parse::<u64>().ok()?;
            if suffix_length == 0 || suffix_length > file_size {
                return None;
            }
            Some((file_size - suffix_length, file_size - 1))
        }
        (true, true) => None,
    }
}

/// Stream a range of bytes from a file
async fn stream_range(
    path: &std::path::Path,
    start: u64,
    end: u64,
    total_size: u64,
    content_type: &str,
) -> Result<Response, StatusCode> {
    let mut file = tokio::fs::File::open(path)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    // Seek to start position
    file.seek(std::io::SeekFrom::Start(start))
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    let range_length = end - start + 1;

    tracing::debug!(
        "Streaming range {}-{}/{} ({} bytes)",
        start,
        end,
        total_size,
        range_length
    );

    // Wrap in a take adapter to limit to the requested range, then stream
    let limited = file.take(range_length);
    let stream = ReaderStream::new(limited);
    let body = Body::from_stream(stream);

    // Return 206 Partial Content
    Ok((
        StatusCode::PARTIAL_CONTENT,
        [
            (header::CONTENT_TYPE, content_type.to_string()),
            (header::CONTENT_LENGTH, range_length.to_string()),
            (header::ACCEPT_RANGES, "bytes".to_string()),
            (
                header::CONTENT_RANGE,
                format!("bytes {}-{}/{}", start, end, total_size),
            ),
        ],
        body,
    )
        .into_response())
}

/// Update track metadata
async fn update_track(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(update): Json<TrackMetadataUpdate>,
) -> Result<Json<Track>, StatusCode> {
    tracing::debug!(
        "Updating track {} with metadata: title={:?}, artist={:?}, album={:?}",
        id,
        update.title,
        update.artist,
        update.album
    );

    let result = state
        .library
        .update_track_metadata(&id, update)
        .await
        .map(Json)
        .map_err(|e| {
            tracing::error!("Failed to update track metadata: {}", e);
            StatusCode::INTERNAL_SERVER_ERROR
        });

    if result.is_ok() {
        tracing::debug!("Successfully updated track {}", id);
    }

    result
}

/// List all albums
async fn list_albums(State(state): State<AppState>) -> Json<Vec<Album>> {
    tracing::debug!("Fetching all albums");
    let albums = state.library.get_albums().await;
    tracing::debug!("Returning {} albums", albums.len());
    Json(albums)
}

/// Get a specific album by name
async fn get_album(
    State(state): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Album>, StatusCode> {
    tracing::debug!("Fetching album: {}", name);
    let result = state
        .library
        .get_album(&name)
        .await
        .map(Json)
        .ok_or(StatusCode::NOT_FOUND);

    if result.is_ok() {
        tracing::debug!("Album {} found", name);
    } else {
        tracing::warn!("Album {} not found", name);
    }

    result
}

/// List all artists
async fn list_artists(State(state): State<AppState>) -> Json<Vec<Artist>> {
    tracing::debug!("Fetching all artists");
    let artists = state.library.get_artists().await;
    tracing::debug!("Returning {} artists", artists.len());
    Json(artists)
}

/// Get a specific artist by name
async fn get_artist(
    State(state): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Artist>, StatusCode> {
    tracing::debug!("Fetching artist: {}", name);
    let result = state
        .library
        .get_artist(&name)
        .await
        .map(Json)
        .ok_or(StatusCode::NOT_FOUND);

    if result.is_ok() {
        tracing::debug!("Artist {} found", name);
    } else {
        tracing::warn!("Artist {} not found", name);
    }

    result
}

/// Get library statistics
async fn get_stats(State(state): State<AppState>) -> Json<LibraryStats> {
    tracing::debug!("Fetching library statistics");
    let stats = state.library.get_stats().await;
    tracing::debug!(
        "Stats: {} tracks, {} albums, {} artists",
        stats.total_tracks,
        stats.total_albums,
        stats.total_artists
    );
    Json(stats)
}

#[derive(serde::Deserialize)]
struct MonthlyTopTracksQuery {
    month: Option<String>,
    limit: Option<i64>,
}

#[derive(serde::Serialize)]
struct MonthlyTopTracksResponse {
    month: String,
    tracks: Vec<crate::stats::MonthlyTrackPlays>,
}

/// Get the most played tracks for a month. Defaults to the current UTC month.
async fn get_monthly_top_tracks(
    State(state): State<AppState>,
    Query(query): Query<MonthlyTopTracksQuery>,
) -> Result<Json<MonthlyTopTracksResponse>, StatusCode> {
    let month = query
        .month
        .unwrap_or_else(|| chrono::Utc::now().format("%Y-%m").to_string());
    if chrono::NaiveDate::parse_from_str(&format!("{month}-01"), "%Y-%m-%d").is_err() {
        return Err(StatusCode::BAD_REQUEST);
    }
    let limit = query.limit.unwrap_or(20);
    if !(1..=100).contains(&limit) {
        return Err(StatusCode::BAD_REQUEST);
    }

    let tracks = state
        .stats_db
        .get_monthly_top_tracks(&month, limit)
        .await
        .map_err(|e| {
            tracing::error!("Failed to fetch monthly top tracks: {}", e);
            StatusCode::INTERNAL_SERVER_ERROR
        })?;

    Ok(Json(MonthlyTopTracksResponse { month, tracks }))
}

#[derive(serde::Deserialize)]
struct DailyRecommendationsQuery {
    date: Option<String>,
}

#[derive(serde::Serialize)]
struct DailyRecommendationsResponse {
    date: String,
    tracks: Vec<Track>,
}

/// Get the daily track recommendations. Defaults to today in the server's
/// local time zone; `date=YYYY-MM-DD` selects another day's picks.
async fn get_daily_recommendations(
    State(state): State<AppState>,
    Query(query): Query<DailyRecommendationsQuery>,
) -> Result<Json<DailyRecommendationsResponse>, StatusCode> {
    let date = match query.date {
        Some(date) => chrono::NaiveDate::parse_from_str(&date, "%Y-%m-%d")
            .map_err(|_| StatusCode::BAD_REQUEST)?,
        None => chrono::Local::now().date_naive(),
    };

    let tracks = state.library.get_tracks().await;
    Ok(Json(DailyRecommendationsResponse {
        date: date.to_string(),
        tracks: pick_daily_tracks(&tracks, date, DAILY_RECOMMENDATION_COUNT),
    }))
}

/// Get cover art for a track
async fn get_cover(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Response, StatusCode> {
    tracing::debug!("Fetching cover art for track: {}", id);

    let track = state
        .library
        .get_track(&id)
        .await
        .ok_or(StatusCode::NOT_FOUND)?;

    match state.library.get_cover_art(&track.path).await {
        Ok(Some(image_data)) => {
            tracing::debug!(
                "Found cover art for track: {} ({} bytes)",
                id,
                image_data.len()
            );

            // Try to determine MIME type from image data
            let mime_type = if image_data.starts_with(&[0xFF, 0xD8, 0xFF]) {
                "image/jpeg"
            } else if image_data.starts_with(&[0x89, 0x50, 0x4E, 0x47]) {
                "image/png"
            } else {
                "image/jpeg" // Default to JPEG
            };

            Ok((
                StatusCode::OK,
                [
                    (header::CONTENT_TYPE, mime_type),
                    (header::CACHE_CONTROL, "public, max-age=3600"),
                ],
                image_data,
            )
                .into_response())
        }
        Ok(None) => {
            tracing::debug!("No cover art found for track: {}", id);
            Err(StatusCode::NOT_FOUND)
        }
        Err(e) => {
            tracing::error!("Error reading cover art for track {}: {}", id, e);
            Err(StatusCode::INTERNAL_SERVER_ERROR)
        }
    }
}

/// Upload cover art for a track
async fn upload_cover(
    State(state): State<AppState>,
    Path(id): Path<String>,
    mut multipart: Multipart,
) -> Result<Json<Track>, StatusCode> {
    tracing::debug!("Uploading cover art for track: {}", id);

    let mut image_data: Option<Vec<u8>> = None;
    let mut mime_type = "image/jpeg".to_string();

    // Process multipart form data
    while let Some(field) = multipart.next_field().await.map_err(|e| {
        tracing::error!("Error reading multipart field: {}", e);
        StatusCode::BAD_REQUEST
    })? {
        let name = field.name().unwrap_or("").to_string();

        if name == "image" || name == "cover" {
            if let Some(content_type) = field.content_type() {
                mime_type = content_type.to_string();
            }

            let data = field.bytes().await.map_err(|e| {
                tracing::error!("Error reading image data: {}", e);
                StatusCode::BAD_REQUEST
            })?;

            image_data = Some(data.to_vec());
            break;
        }
    }

    let image_data = image_data.ok_or_else(|| {
        tracing::warn!("No image data found in upload for track: {}", id);
        StatusCode::BAD_REQUEST
    })?;

    if image_data.len() > MAX_COVER_SIZE {
        tracing::warn!(
            "Cover art upload too large for track {}: {} bytes (max {})",
            id,
            image_data.len(),
            MAX_COVER_SIZE
        );
        return Err(StatusCode::PAYLOAD_TOO_LARGE);
    }

    // Set the cover art
    state
        .library
        .set_cover_art(&id, image_data, &mime_type)
        .await
        .map_err(|e| {
            tracing::error!("Error setting cover art for track {}: {}", id, e);
            StatusCode::INTERNAL_SERVER_ERROR
        })?;

    // Return updated track
    let track = state
        .library
        .get_track(&id)
        .await
        .ok_or(StatusCode::NOT_FOUND)?;

    tracing::debug!("Successfully uploaded cover art for track: {}", id);
    Ok(Json(track))
}

/// Delete cover art for a track
async fn delete_cover(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Track>, StatusCode> {
    tracing::debug!("Deleting cover art for track: {}", id);

    state.library.remove_cover_art(&id).await.map_err(|e| {
        tracing::error!("Error removing cover art for track {}: {}", id, e);
        StatusCode::INTERNAL_SERVER_ERROR
    })?;

    // Return updated track
    let track = state
        .library
        .get_track(&id)
        .await
        .ok_or(StatusCode::NOT_FOUND)?;

    tracing::debug!("Successfully deleted cover art for track: {}", id);
    Ok(Json(track))
}

// ========== LYRICS ENDPOINTS ==========

/// Get lyrics for a track
async fn get_lyrics(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Lyric>, StatusCode> {
    tracing::debug!("Fetching lyrics for track: {}", id);

    // Check if track exists
    state
        .library
        .get_track(&id)
        .await
        .ok_or(StatusCode::NOT_FOUND)?;

    // Get lyrics from database
    let lyric = state
        .lyrics_db
        .get_lyric(&id)
        .await
        .map_err(|e| {
            tracing::error!("Error fetching lyrics for track {}: {}", id, e);
            StatusCode::INTERNAL_SERVER_ERROR
        })?
        .ok_or_else(|| {
            tracing::debug!("No lyrics found for track: {}", id);
            StatusCode::NOT_FOUND
        })?;

    tracing::debug!("Successfully fetched lyrics for track: {}", id);
    Ok(Json(lyric))
}

/// Upload or update lyrics for a track
async fn upload_lyrics(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(upload): Json<LyricUpload>,
) -> Result<Json<Lyric>, StatusCode> {
    tracing::debug!("Uploading lyrics for track: {}", id);

    if upload.content.len() > MAX_LYRICS_SIZE {
        tracing::warn!(
            "Lyrics upload too large for track {}: {} bytes (max {})",
            id,
            upload.content.len(),
            MAX_LYRICS_SIZE
        );
        return Err(StatusCode::PAYLOAD_TOO_LARGE);
    }

    // Check if track exists
    state
        .library
        .get_track(&id)
        .await
        .ok_or(StatusCode::NOT_FOUND)?;

    // Determine format
    let format = if let Some(fmt) = upload.format {
        LyricFormat::from_str(&fmt)
    } else {
        // Auto-detect format based on content
        if upload.content.contains("[00:") || upload.content.contains("[01:") {
            LyricFormat::Lrc
        } else {
            LyricFormat::Plain
        }
    };

    // Save lyrics
    let mut lyric = state
        .lyrics_db
        .save_lyric(&id, upload.content, format, upload.language, upload.source)
        .await
        .map_err(|e| {
            tracing::error!("Error saving lyrics for track {}: {}", id, e);
            StatusCode::INTERNAL_SERVER_ERROR
        })?;

    if let Some(variants) = upload.variants {
        let saved = async {
            state.lyrics_db.set_variants(&id, &variants).await?;
            state.lyrics_db.get_variants(&id).await
        }
        .await
        .map_err(|e| {
            tracing::error!("Error saving lyric variants for track {}: {}", id, e);
            StatusCode::INTERNAL_SERVER_ERROR
        })?;
        lyric.variants = saved;
    }

    // Update track's has_lyrics flag
    state.library.update_track_lyrics_status(&id, true).await;

    tracing::debug!("Successfully uploaded lyrics for track: {}", id);
    Ok(Json(lyric))
}

/// Delete lyrics for a track
async fn delete_lyrics(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<StatusCode, StatusCode> {
    tracing::debug!("Deleting lyrics for track: {}", id);

    // Check if track exists
    state
        .library
        .get_track(&id)
        .await
        .ok_or(StatusCode::NOT_FOUND)?;

    // Delete lyrics
    let deleted = state.lyrics_db.delete_lyric(&id).await.map_err(|e| {
        tracing::error!("Error deleting lyrics for track {}: {}", id, e);
        StatusCode::INTERNAL_SERVER_ERROR
    })?;

    if !deleted {
        tracing::debug!("No lyrics found to delete for track: {}", id);
        return Err(StatusCode::NOT_FOUND);
    }

    // Update track's has_lyrics flag
    state.library.update_track_lyrics_status(&id, false).await;

    tracing::debug!("Successfully deleted lyrics for track: {}", id);
    Ok(StatusCode::NO_CONTENT)
}

// ========== LYRICS SEARCH ENDPOINTS ==========

use serde::Deserialize;

#[derive(Debug, Deserialize)]
struct LyricsSearchQuery {
    q: String,
    provider: String,
    artist: Option<String>,
}

/// Search for lyrics from external providers
async fn search_lyrics(
    State(state): State<AppState>,
    axum::extract::Query(query): axum::extract::Query<LyricsSearchQuery>,
) -> Result<Json<Vec<FetcherSearchResult>>, StatusCode> {
    tracing::debug!(
        "Searching lyrics: query='{}', provider='{}', artist='{:?}'",
        query.q,
        query.provider,
        query.artist
    );

    // Build lyrics query
    let mut lyrics_query = LyricsQuery::new(&query.q);
    if let Some(artist) = query.artist {
        lyrics_query = lyrics_query.with_artist(artist);
    }

    // Select provider and search
    let results = match query.provider.as_str() {
        "netease" => {
            let provider = state.netease_provider.as_ref().ok_or_else(|| {
                tracing::error!("NetEase provider not initialized");
                StatusCode::SERVICE_UNAVAILABLE
            })?;

            provider.search(&lyrics_query).await.map_err(|e| {
                tracing::error!("NetEase search error: {}", e);
                StatusCode::INTERNAL_SERVER_ERROR
            })?
        }
        "qqmusic" => {
            let provider = state.qqmusic_provider.as_ref().ok_or_else(|| {
                tracing::error!("QQ Music provider not initialized");
                StatusCode::SERVICE_UNAVAILABLE
            })?;

            provider.search(&lyrics_query).await.map_err(|e| {
                tracing::error!("QQ Music search error: {}", e);
                StatusCode::INTERNAL_SERVER_ERROR
            })?
        }
        _ => {
            tracing::warn!("Unknown provider: {}", query.provider);
            return Err(StatusCode::BAD_REQUEST);
        }
    };

    tracing::debug!("Found {} lyrics search results", results.len());
    Ok(Json(results))
}

/// Fetch lyrics from a specific provider by song ID
async fn fetch_lyrics_from_provider(
    State(state): State<AppState>,
    Path((provider, song_id)): Path<(String, String)>,
) -> Result<Json<LyricsResponse>, StatusCode> {
    tracing::debug!(
        "Fetching lyrics: provider='{}', song_id='{}'",
        provider,
        song_id
    );

    let lyrics = match provider.as_str() {
        "netease" => {
            let provider = state.netease_provider.as_ref().ok_or_else(|| {
                tracing::error!("NetEase provider not initialized");
                StatusCode::SERVICE_UNAVAILABLE
            })?;

            provider.fetch(&song_id).await.map_err(|e| {
                tracing::error!("NetEase fetch error: {}", e);
                StatusCode::INTERNAL_SERVER_ERROR
            })?
        }
        "qqmusic" => {
            let provider = state.qqmusic_provider.as_ref().ok_or_else(|| {
                tracing::error!("QQ Music provider not initialized");
                StatusCode::SERVICE_UNAVAILABLE
            })?;

            provider.fetch(&song_id).await.map_err(|e| {
                tracing::error!("QQ Music fetch error: {}", e);
                StatusCode::INTERNAL_SERVER_ERROR
            })?
        }
        _ => {
            tracing::warn!("Unknown provider: {}", provider);
            return Err(StatusCode::BAD_REQUEST);
        }
    };

    tracing::debug!("Successfully fetched lyrics from {}", provider);
    Ok(Json(lyrics))
}

// ========== PLAYLIST ENDPOINTS ==========

/// Hide tracks that are gone from the library or disk. Stored playlist rows are left
/// untouched, so tracks reappear if their files come back.
async fn hide_missing_tracks(library: &MusicLibrary, playlists: &mut [Playlist]) {
    // With the library root unavailable (e.g. unmounted drive) every file looks missing
    if !library.library_path().exists() {
        return;
    }

    let ids: Vec<String> = playlists
        .iter()
        .flat_map(|p| p.tracks.iter().cloned())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let missing = library.find_missing_track_ids(&ids).await;
    if missing.is_empty() {
        return;
    }

    for playlist in playlists {
        playlist.tracks.retain(|id| !missing.contains(id));
    }
}

/// List all playlists
async fn list_playlists(State(state): State<AppState>) -> Result<Json<Vec<Playlist>>, StatusCode> {
    tracing::debug!("Fetching all playlists");

    let mut playlists = state.playlist_db.get_playlists().await.map_err(|e| {
        tracing::error!("Error fetching playlists: {}", e);
        StatusCode::INTERNAL_SERVER_ERROR
    })?;
    hide_missing_tracks(&state.library, &mut playlists).await;

    tracing::debug!("Returning {} playlists", playlists.len());
    Ok(Json(playlists))
}

/// Get a specific playlist by ID
async fn get_playlist(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Playlist>, StatusCode> {
    tracing::debug!("Fetching playlist: {}", id);

    let mut playlist = state
        .playlist_db
        .get_playlist(&id)
        .await
        .map_err(|e| {
            tracing::error!("Error fetching playlist {}: {}", id, e);
            StatusCode::INTERNAL_SERVER_ERROR
        })?
        .ok_or_else(|| {
            tracing::debug!("Playlist {} not found", id);
            StatusCode::NOT_FOUND
        })?;
    hide_missing_tracks(&state.library, std::slice::from_mut(&mut playlist)).await;

    tracing::debug!(
        "Playlist {} found with {} tracks",
        id,
        playlist.tracks.len()
    );
    Ok(Json(playlist))
}

/// Create a new playlist
async fn create_playlist(
    State(state): State<AppState>,
    Json(create): Json<PlaylistCreate>,
) -> Result<Json<Playlist>, StatusCode> {
    tracing::debug!("Creating playlist: {}", create.name);

    let playlist = state
        .playlist_db
        .create_playlist(create)
        .await
        .map_err(|e| {
            tracing::error!("Error creating playlist: {}", e);
            StatusCode::INTERNAL_SERVER_ERROR
        })?;

    tracing::debug!("Successfully created playlist: {}", playlist.id);
    Ok(Json(playlist))
}

/// Update a playlist
async fn update_playlist(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(mut update): Json<PlaylistUpdate>,
) -> Result<Json<Playlist>, StatusCode> {
    tracing::debug!("Updating playlist: {}", id);

    // Clients only see available tracks, so a full replacement must not drop hidden ones
    if let Some(new_tracks) = update.tracks.as_mut() {
        let stored = state
            .playlist_db
            .get_playlist(&id)
            .await
            .map_err(|e| {
                tracing::error!("Error fetching playlist {}: {}", id, e);
                StatusCode::INTERNAL_SERVER_ERROR
            })?
            .ok_or(StatusCode::NOT_FOUND)?;
        let mut filtered = [stored.clone()];
        hide_missing_tracks(&state.library, &mut filtered).await;
        let hidden = stored
            .tracks
            .iter()
            .filter(|t| !filtered[0].tracks.contains(t) && !new_tracks.contains(t))
            .cloned()
            .collect::<Vec<_>>();
        new_tracks.extend(hidden);
    }

    let mut playlist = state
        .playlist_db
        .update_playlist(&id, update)
        .await
        .map_err(|e| {
            tracing::error!("Error updating playlist {}: {}", id, e);
            StatusCode::INTERNAL_SERVER_ERROR
        })?
        .ok_or_else(|| {
            tracing::debug!("Playlist {} not found", id);
            StatusCode::NOT_FOUND
        })?;

    hide_missing_tracks(&state.library, std::slice::from_mut(&mut playlist)).await;

    tracing::debug!("Successfully updated playlist: {}", id);
    Ok(Json(playlist))
}

/// Delete a playlist
async fn delete_playlist(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<StatusCode, StatusCode> {
    tracing::debug!("Deleting playlist: {}", id);

    let deleted = state.playlist_db.delete_playlist(&id).await.map_err(|e| {
        tracing::error!("Error deleting playlist {}: {}", id, e);
        StatusCode::INTERNAL_SERVER_ERROR
    })?;

    if deleted {
        tracing::debug!("Successfully deleted playlist: {}", id);
        Ok(StatusCode::NO_CONTENT)
    } else {
        tracing::debug!("Playlist {} not found", id);
        Err(StatusCode::NOT_FOUND)
    }
}

/// Add a track to a playlist
async fn add_track_to_playlist(
    State(state): State<AppState>,
    Path((playlist_id, track_id)): Path<(String, String)>,
) -> Result<Json<Playlist>, StatusCode> {
    tracing::debug!("Adding track {} to playlist {}", track_id, playlist_id);

    // Verify track exists
    state.library.get_track(&track_id).await.ok_or_else(|| {
        tracing::warn!("Track {} not found", track_id);
        StatusCode::NOT_FOUND
    })?;

    let mut playlist = state
        .playlist_db
        .add_track_to_playlist(&playlist_id, &track_id)
        .await
        .map_err(|e| {
            tracing::error!("Error adding track to playlist: {}", e);
            StatusCode::INTERNAL_SERVER_ERROR
        })?
        .ok_or_else(|| {
            tracing::debug!("Playlist {} not found", playlist_id);
            StatusCode::NOT_FOUND
        })?;

    hide_missing_tracks(&state.library, std::slice::from_mut(&mut playlist)).await;

    tracing::debug!(
        "Successfully added track {} to playlist {}",
        track_id,
        playlist_id
    );
    Ok(Json(playlist))
}

/// Remove a track from a playlist
async fn remove_track_from_playlist(
    State(state): State<AppState>,
    Path((playlist_id, track_id)): Path<(String, String)>,
) -> Result<Json<Playlist>, StatusCode> {
    tracing::debug!("Removing track {} from playlist {}", track_id, playlist_id);

    let mut playlist = state
        .playlist_db
        .remove_track_from_playlist(&playlist_id, &track_id)
        .await
        .map_err(|e| {
            tracing::error!("Error removing track from playlist: {}", e);
            StatusCode::INTERNAL_SERVER_ERROR
        })?
        .ok_or_else(|| {
            tracing::debug!("Playlist {} or track {} not found", playlist_id, track_id);
            StatusCode::NOT_FOUND
        })?;

    hide_missing_tracks(&state.library, std::slice::from_mut(&mut playlist)).await;

    tracing::debug!(
        "Successfully removed track {} from playlist {}",
        track_id,
        playlist_id
    );
    Ok(Json(playlist))
}

// ========== FAVORITE ARTIST ENDPOINTS ==========

/// List all favorite artists
async fn list_favorite_artists(
    State(state): State<AppState>,
) -> Result<Json<Vec<FavoriteArtist>>, StatusCode> {
    tracing::debug!("Fetching all favorite artists");

    let favorites = state.favorites_db.get_favorite_artists().await.map_err(|e| {
        tracing::error!("Error fetching favorite artists: {}", e);
        StatusCode::INTERNAL_SERVER_ERROR
    })?;

    tracing::debug!("Returning {} favorite artists", favorites.len());
    Ok(Json(favorites))
}

/// Add an artist to favorites
async fn add_favorite_artist(
    State(state): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<FavoriteArtist>, StatusCode> {
    tracing::debug!("Adding artist to favorites: {}", name);

    // Verify artist exists in the library
    if state.library.get_artist(&name).await.is_none() {
        tracing::warn!("Artist not found: {}", name);
        return Err(StatusCode::NOT_FOUND);
    }

    let favorite = state
        .favorites_db
        .add_favorite_artist(&name)
        .await
        .map_err(|e| {
            tracing::error!("Error adding favorite artist {}: {}", name, e);
            StatusCode::INTERNAL_SERVER_ERROR
        })?;

    state
        .library
        .update_artist_favorite_status(&name, true)
        .await;

    tracing::debug!("Successfully added artist to favorites: {}", name);
    Ok(Json(favorite))
}

/// Remove an artist from favorites
async fn remove_favorite_artist(
    State(state): State<AppState>,
    Path(name): Path<String>,
) -> Result<StatusCode, StatusCode> {
    tracing::debug!("Removing artist from favorites: {}", name);

    let removed = state
        .favorites_db
        .remove_favorite_artist(&name)
        .await
        .map_err(|e| {
            tracing::error!("Error removing favorite artist {}: {}", name, e);
            StatusCode::INTERNAL_SERVER_ERROR
        })?;

    if !removed {
        tracing::debug!("Artist {} was not in favorites", name);
        return Err(StatusCode::NOT_FOUND);
    }

    state
        .library
        .update_artist_favorite_status(&name, false)
        .await;

    tracing::debug!("Successfully removed artist from favorites: {}", name);
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_range_full_range() {
        assert_eq!(parse_range("bytes=0-499", 1000), Some((0, 499)));
    }

    #[test]
    fn parse_range_middle() {
        assert_eq!(parse_range("bytes=100-599", 1000), Some((100, 599)));
    }

    #[test]
    fn parse_range_end_clamped_to_file_size() {
        // Requested end exceeds file size — should be clamped
        assert_eq!(parse_range("bytes=0-9999", 1000), Some((0, 999)));
    }

    #[test]
    fn parse_range_open_end() {
        // "bytes=500-" means from 500 to end of file
        assert_eq!(parse_range("bytes=500-", 1000), Some((500, 999)));
    }

    #[test]
    fn parse_range_open_end_from_zero() {
        assert_eq!(parse_range("bytes=0-", 1000), Some((0, 999)));
    }

    #[test]
    fn parse_range_suffix() {
        // "bytes=-200" means last 200 bytes
        assert_eq!(parse_range("bytes=-200", 1000), Some((800, 999)));
    }

    #[test]
    fn parse_range_suffix_entire_file() {
        assert_eq!(parse_range("bytes=-1000", 1000), Some((0, 999)));
    }

    #[test]
    fn parse_range_start_equals_end() {
        // Single byte range
        assert_eq!(parse_range("bytes=500-500", 1000), Some((500, 500)));
    }

    #[test]
    fn parse_range_last_byte() {
        assert_eq!(parse_range("bytes=999-999", 1000), Some((999, 999)));
    }

    #[test]
    fn parse_range_invalid_start_greater_than_end() {
        assert_eq!(parse_range("bytes=500-100", 1000), None);
    }

    #[test]
    fn parse_range_invalid_start_at_file_size() {
        assert_eq!(parse_range("bytes=1000-", 1000), None);
    }

    #[test]
    fn parse_range_invalid_start_beyond_file_size() {
        assert_eq!(parse_range("bytes=1500-", 1000), None);
    }

    #[test]
    fn parse_range_invalid_suffix_zero() {
        assert_eq!(parse_range("bytes=-0", 1000), None);
    }

    #[test]
    fn parse_range_invalid_suffix_exceeds_file_size() {
        assert_eq!(parse_range("bytes=-1001", 1000), None);
    }

    #[test]
    fn parse_range_invalid_missing_prefix() {
        assert_eq!(parse_range("0-499", 1000), None);
    }

    #[test]
    fn parse_range_invalid_wrong_prefix() {
        assert_eq!(parse_range("chars=0-499", 1000), None);
    }

    #[test]
    fn parse_range_invalid_both_empty() {
        assert_eq!(parse_range("bytes=-", 1000), None);
    }

    #[test]
    fn parse_range_invalid_non_numeric() {
        assert_eq!(parse_range("bytes=abc-def", 1000), None);
    }

    #[test]
    fn parse_range_zero_size_file() {
        assert_eq!(parse_range("bytes=0-", 0), None);
        assert_eq!(parse_range("bytes=-1", 0), None);
    }
}
