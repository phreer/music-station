use anyhow::{Context, Result};
use clap::Parser;
use rodio::{Decoder, OutputStream, Sink};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::Cursor;
use std::time::Duration;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Track {
    id: String,
    path: std::path::PathBuf,
    title: Option<String>,
    artist: Option<String>,
    album: Option<String>,
    #[serde(default)]
    album_artist: Option<String>,
    #[serde(default)]
    genre: Option<String>,
    #[serde(default)]
    year: Option<String>,
    #[serde(default)]
    track_number: Option<String>,
    #[serde(default)]
    disc_number: Option<String>,
    #[serde(default)]
    composer: Option<String>,
    duration_secs: Option<u64>,
    file_size: u64,
    play_count: u64,
    #[serde(default)]
    has_cover: bool,
    #[serde(default)]
    has_lyrics: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Playlist {
    id: String,
    name: String,
    description: Option<String>,
    tracks: Vec<String>,
    created_at: String,
    updated_at: String,
}

#[derive(Debug, Serialize)]
struct PlaylistCreate {
    name: String,
    description: Option<String>,
}

#[derive(Debug, Serialize)]
struct PlaylistUpdate {
    name: Option<String>,
    description: Option<String>,
    tracks: Option<Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct FavoriteArtist {
    artist_name: String,
    favorited_at: String,
}

#[derive(Parser)]
#[command(name = "music-client")]
#[command(about = "Music Station CLI Client", long_about = None)]
struct Cli {
    /// Server URL
    #[arg(short, long, default_value = "http://localhost:3000")]
    server: String,

    /// Command to execute
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Parser)]
enum Command {
    /// List all tracks
    List,
    /// Show track details
    Info { id: String },
    /// Play a track by ID
    Play { id: String },
    /// Play all tracks in the library
    PlayAll,
    /// Playlist management commands
    #[command(subcommand)]
    Playlist(PlaylistCommand),
    /// Artist favorite management commands
    #[command(subcommand)]
    Favorite(FavoriteCommand),
    /// Daily recommendation commands
    #[command(subcommand)]
    Daily(DailyCommand),
}

#[derive(Parser)]
enum DailyCommand {
    /// List the daily recommended tracks
    #[command(after_help = LIST_FORMAT_HELP)]
    List {
        /// Date as YYYY-MM-DD; defaults to today on the server
        #[arg(short, long)]
        date: Option<String>,
        /// Output template using {{.Field}} placeholders (one line per track).
        /// Defaults to "{{.Title}}\t{{.Artist}}\t{{.Album}}"
        #[arg(short, long)]
        format: Option<String>,
    },
    /// Play the daily recommended tracks
    Play {
        /// Date as YYYY-MM-DD; defaults to today on the server
        #[arg(short, long)]
        date: Option<String>,
    },
}

#[derive(Parser)]
enum PlaylistCommand {
    /// List all playlists, or the tracks of one playlist when an ID is given
    #[command(after_help = LIST_FORMAT_HELP)]
    List {
        /// Playlist ID; omit to list all playlists
        id: Option<String>,
        /// Output template using {{.Field}} placeholders (one line per entry).
        /// Defaults to "{{.Title}}\t{{.Artist}}\t{{.Album}}" for tracks
        #[arg(short, long)]
        format: Option<String>,
    },
    /// Create a new playlist
    Create {
        /// Playlist name
        name: String,
        /// Playlist description
        #[arg(short, long)]
        description: Option<String>,
    },
    /// Show playlist metadata
    Info {
        /// Playlist ID
        id: String,
    },
    /// Update playlist
    Update {
        /// Playlist ID
        id: String,
        /// New name
        #[arg(short, long)]
        name: Option<String>,
        /// New description
        #[arg(short, long)]
        description: Option<String>,
    },
    /// Delete a playlist
    Delete {
        /// Playlist ID
        id: String,
    },
    /// Add track to playlist
    AddTrack {
        /// Playlist ID
        playlist_id: String,
        /// Track IDs to add
        track_ids: Vec<String>,
    },
    /// Remove track from playlist
    RemoveTrack {
        /// Playlist ID
        playlist_id: String,
        /// Track IDs to remove
        track_ids: Vec<String>,
    },
    /// Play all tracks in a playlist
    Play {
        /// Playlist ID
        id: String,
    },
}

#[derive(Parser)]
enum FavoriteCommand {
    /// List all favorite artists
    List,
    /// Add an artist to favorites
    Add {
        /// Artist name
        name: String,
    },
    /// Remove an artist from favorites
    Remove {
        /// Artist name
        name: String,
    },
}

const DEFAULT_TRACK_FORMAT: &str = "{{.Title}}\\t{{.Artist}}\\t{{.Album}}";

const LIST_FORMAT_HELP: &str = "\
Format fields (case-insensitive, e.g. {{.FullPath}} {{.Title}}):
  Tracks (list <id>):  Index ID Path FullPath FileName Title Artist Album AlbumArtist
                       Genre Year TrackNumber DiscNumber Composer Duration DurationSecs
                       FileSize PlayCount HasCover HasLyrics
  Playlists (list):    Index ID Name Description Tracks CreatedAt UpdatedAt
Index is 1-based. Escapes \\n, \\t and \\\\ are supported in the template.";

const TRACK_FIELDS: &[&str] = &[
    "index",
    "id",
    "path",
    "fullpath",
    "filename",
    "title",
    "artist",
    "album",
    "albumartist",
    "genre",
    "year",
    "tracknumber",
    "discnumber",
    "composer",
    "duration",
    "durationsecs",
    "filesize",
    "playcount",
    "hascover",
    "haslyrics",
];

const PLAYLIST_FIELDS: &[&str] = &[
    "index",
    "id",
    "name",
    "description",
    "tracks",
    "createdat",
    "updatedat",
];

#[derive(Debug)]
enum Segment {
    Text(String),
    Field(String),
}

/// Go-template-like output format: literal text with `{{.Field}}` placeholders.
#[derive(Debug)]
struct Template {
    segments: Vec<Segment>,
}

impl Template {
    /// Parses `format`, validating placeholders against `known` (lowercase names).
    /// Placeholder names are case-insensitive and ignore `_`.
    fn parse(format: &str, known: &[&str]) -> Result<Self> {
        let mut segments = Vec::new();
        let mut rest = format;
        while let Some(start) = rest.find("{{") {
            if start > 0 {
                segments.push(Segment::Text(unescape(&rest[..start])));
            }
            let after = &rest[start + 2..];
            let end = after
                .find("}}")
                .with_context(|| format!("Unclosed '{{{{' in format: {}", format))?;
            let raw = after[..end].trim();
            let name = raw
                .strip_prefix('.')
                .with_context(|| format!("Placeholder '{{{{{}}}}}' must start with '.'", raw))?
                .to_lowercase()
                .replace('_', "");
            if !known.contains(&name.as_str()) {
                anyhow::bail!(
                    "Unknown field '{}'. Available fields: {}",
                    raw,
                    known.join(", ")
                );
            }
            segments.push(Segment::Field(name));
            rest = &after[end + 2..];
        }
        if !rest.is_empty() {
            segments.push(Segment::Text(unescape(rest)));
        }
        Ok(Self { segments })
    }

    fn render(&self, field: impl Fn(&str) -> String) -> String {
        self.segments
            .iter()
            .map(|seg| match seg {
                Segment::Text(text) => text.clone(),
                Segment::Field(name) => field(name),
            })
            .collect()
    }
}

fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('\\') => out.push('\\'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

fn track_field(track: &Track, index: usize, field: &str) -> String {
    let opt = |v: &Option<String>| v.clone().unwrap_or_default();
    match field {
        "index" => (index + 1).to_string(),
        "id" => track.id.clone(),
        "path" | "fullpath" => track.path.display().to_string(),
        "filename" => track
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        "title" => opt(&track.title),
        "artist" => opt(&track.artist),
        "album" => opt(&track.album),
        "albumartist" => opt(&track.album_artist),
        "genre" => opt(&track.genre),
        "year" => opt(&track.year),
        "tracknumber" => opt(&track.track_number),
        "discnumber" => opt(&track.disc_number),
        "composer" => opt(&track.composer),
        "duration" => track
            .duration_secs
            .map(|d| format!("{:02}:{:02}", d / 60, d % 60))
            .unwrap_or_default(),
        "durationsecs" => track
            .duration_secs
            .map(|d| d.to_string())
            .unwrap_or_default(),
        "filesize" => track.file_size.to_string(),
        "playcount" => track.play_count.to_string(),
        "hascover" => track.has_cover.to_string(),
        "haslyrics" => track.has_lyrics.to_string(),
        _ => String::new(),
    }
}

fn playlist_field(playlist: &Playlist, index: usize, field: &str) -> String {
    match field {
        "index" => (index + 1).to_string(),
        "id" => playlist.id.clone(),
        "name" => playlist.name.clone(),
        "description" => playlist.description.clone().unwrap_or_default(),
        "tracks" => playlist.tracks.len().to_string(),
        "createdat" => playlist.created_at.clone(),
        "updatedat" => playlist.updated_at.clone(),
        _ => String::new(),
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();

    match cli.command.unwrap_or(Command::List) {
        Command::List => list_tracks(&cli.server).await?,
        Command::Info { id } => show_track_info(&cli.server, &id).await?,
        Command::Play { id } => play_track(&cli.server, &id).await?,
        Command::PlayAll => play_all_tracks(&cli.server).await?,
        Command::Playlist(playlist_cmd) => {
            handle_playlist_command(&cli.server, playlist_cmd).await?
        }
        Command::Favorite(favorite_cmd) => {
            handle_favorite_command(&cli.server, favorite_cmd).await?
        }
        Command::Daily(daily_cmd) => handle_daily_command(&cli.server, daily_cmd).await?,
    }

    Ok(())
}

async fn list_tracks(server: &str) -> Result<()> {
    let url = format!("{}/tracks", server);
    let response = reqwest::get(&url)
        .await
        .context("Failed to connect to server")?;

    if !response.status().is_success() {
        anyhow::bail!("Server returned error: {}", response.status());
    }

    let tracks: Vec<Track> = response.json().await.context("Failed to parse response")?;

    if tracks.is_empty() {
        println!("No tracks found in the library.");
        return Ok(());
    }

    println!("Music Library ({} tracks):", tracks.len());
    println!("{:-<80}", "");

    for (idx, track) in tracks.iter().enumerate() {
        let title = track.title.as_deref().unwrap_or("Unknown Title");
        let artist = track.artist.as_deref().unwrap_or("Unknown Artist");
        let album = track.album.as_deref().unwrap_or("Unknown Album");

        println!("{}. {} - {}", idx + 1, artist, title);
        println!("   Album: {}", album);

        if let Some(duration) = track.duration_secs {
            let minutes = duration / 60;
            let seconds = duration % 60;
            println!("   Duration: {:02}:{:02}", minutes, seconds);
        }

        println!("   File: {}", track.path.display());
        println!("   ID: {}", track.id);
        println!("   Stream: {}/stream/{}", server, track.id);
        println!();
    }

    Ok(())
}

async fn show_track_info(server: &str, id: &str) -> Result<()> {
    let url = format!("{}/tracks/{}", server, id);
    let response = reqwest::get(&url)
        .await
        .context("Failed to connect to server")?;

    if response.status() == reqwest::StatusCode::NOT_FOUND {
        anyhow::bail!("Track not found");
    }

    if !response.status().is_success() {
        anyhow::bail!("Server returned error: {}", response.status());
    }

    let track: Track = response.json().await.context("Failed to parse response")?;

    println!("Track Information:");
    println!("{:-<80}", "");
    println!("Title:    {}", track.title.as_deref().unwrap_or("Unknown"));
    println!("Artist:   {}", track.artist.as_deref().unwrap_or("Unknown"));
    println!("Album:    {}", track.album.as_deref().unwrap_or("Unknown"));

    if let Some(duration) = track.duration_secs {
        let minutes = duration / 60;
        let seconds = duration % 60;
        println!("Duration: {:02}:{:02}", minutes, seconds);
    }

    println!("File:     {}", track.path.display());
    println!("Size:     {} bytes", track.file_size);
    println!("Plays:    {}", track.play_count);
    println!("ID:       {}", track.id);
    println!("Stream:   {}/stream/{}", server, track.id);

    Ok(())
}

async fn play_track(server: &str, id: &str) -> Result<()> {
    // Fetch track info first
    let track_url = format!("{}/tracks/{}", server, id);
    let track_response = reqwest::get(&track_url)
        .await
        .context("Failed to connect to server")?;

    if track_response.status() == reqwest::StatusCode::NOT_FOUND {
        anyhow::bail!("Track not found");
    }

    let track: Track = track_response
        .json()
        .await
        .context("Failed to parse track info")?;

    // Display track info
    println!("Now Playing:");
    println!("{:-<80}", "");
    println!("Title:  {}", track.title.as_deref().unwrap_or("Unknown"));
    println!("Artist: {}", track.artist.as_deref().unwrap_or("Unknown"));
    println!("Album:  {}", track.album.as_deref().unwrap_or("Unknown"));
    if let Some(duration) = track.duration_secs {
        let minutes = duration / 60;
        let seconds = duration % 60;
        println!("Duration: {:02}:{:02}", minutes, seconds);
    }
    println!("{:-<80}", "");
    println!();

    // Increment play count
    let play_url = format!("{}/tracks/{}/play", server, id);
    let client = reqwest::Client::new();
    if let Err(e) = client.post(&play_url).send().await {
        eprintln!("Warning: Failed to increment play count: {}", e);
    }

    // Stream and play the audio
    let stream_url = format!("{}/stream/{}", server, id);
    println!("Streaming from: {}", stream_url);

    let response = reqwest::get(&stream_url)
        .await
        .context("Failed to stream audio")?;

    if !response.status().is_success() {
        anyhow::bail!("Failed to stream audio: {}", response.status());
    }

    let audio_data = response
        .bytes()
        .await
        .context("Failed to download audio data")?;

    // Create audio output stream
    let (_stream, stream_handle) =
        OutputStream::try_default().context("Failed to initialize audio output")?;

    let sink = Sink::try_new(&stream_handle).context("Failed to create audio sink")?;

    // Decode and play
    let cursor = Cursor::new(audio_data.to_vec());
    let source = Decoder::new(cursor).context("Failed to decode audio")?;

    sink.append(source);

    println!("▶️  Playing... (Press Ctrl+C to stop)");

    // Wait for playback to finish
    sink.sleep_until_end();

    println!("\n✓ Playback finished");

    Ok(())
}

async fn play_all_tracks(server: &str) -> Result<()> {
    // Get all tracks
    let url = format!("{}/tracks", server);
    let response = reqwest::get(&url)
        .await
        .context("Failed to connect to server")?;

    if !response.status().is_success() {
        anyhow::bail!("Server returned error: {}", response.status());
    }

    let tracks: Vec<Track> = response.json().await.context("Failed to parse response")?;

    if tracks.is_empty() {
        println!("No tracks found in the library.");
        return Ok(());
    }

    println!("Playing {} tracks from the library", tracks.len());
    println!("{:=<80}", "");
    println!();

    play_tracks(server, &tracks).await
}

/// Streams `tracks` in order through a single audio sink and waits for playback to finish.
async fn play_tracks(server: &str, tracks: &[Track]) -> Result<()> {
    // Create audio output stream once for all tracks
    let (_stream, stream_handle) =
        OutputStream::try_default().context("Failed to initialize audio output")?;

    let sink = Sink::try_new(&stream_handle).context("Failed to create audio sink")?;

    // Play each track
    for (idx, track) in tracks.iter().enumerate() {
        println!("[{}/{}] Now Playing:", idx + 1, tracks.len());
        println!("  Title:  {}", track.title.as_deref().unwrap_or("Unknown"));
        println!("  Artist: {}", track.artist.as_deref().unwrap_or("Unknown"));
        println!("  Album:  {}", track.album.as_deref().unwrap_or("Unknown"));

        // Stream the audio
        let stream_url = format!("{}/stream/{}", server, track.id);

        match reqwest::get(&stream_url).await {
            Ok(response) => {
                if let Ok(audio_data) = response.bytes().await {
                    let cursor = Cursor::new(audio_data.to_vec());
                    if let Ok(source) = Decoder::new(cursor) {
                        sink.append(source);
                        println!("  ▶️  Playing...");
                    } else {
                        println!("  ⚠️  Failed to decode audio");
                    }
                } else {
                    println!("  ⚠️  Failed to download audio");
                }
            }
            Err(e) => {
                println!("  ⚠️  Failed to stream: {}", e);
            }
        }

        // Wait a bit for the track to start before queuing next
        tokio::time::sleep(Duration::from_millis(100)).await;
        println!();
    }

    println!("All tracks queued. Playing... (Press Ctrl+C to stop)");

    // Wait for all playback to finish
    sink.sleep_until_end();

    println!("\n✓ Playback finished");

    Ok(())
}

async fn handle_playlist_command(server: &str, cmd: PlaylistCommand) -> Result<()> {
    match cmd {
        PlaylistCommand::List { id, format } => match id {
            Some(id) => list_playlist_tracks(server, &id, format.as_deref()).await,
            None => list_playlists(server, format.as_deref()).await,
        },
        PlaylistCommand::Create { name, description } => {
            create_playlist(server, name, description).await
        }
        PlaylistCommand::Info { id } => show_playlist_info(server, &id).await,
        PlaylistCommand::Update {
            id,
            name,
            description,
        } => update_playlist(server, &id, name, description).await,
        PlaylistCommand::Delete { id } => delete_playlist(server, &id).await,
        PlaylistCommand::AddTrack {
            playlist_id,
            track_ids,
        } => add_tracks_to_playlist(server, &playlist_id, track_ids).await,
        PlaylistCommand::RemoveTrack {
            playlist_id,
            track_ids,
        } => remove_tracks_from_playlist(server, &playlist_id, track_ids).await,
        PlaylistCommand::Play { id } => play_playlist(server, &id).await,
    }
}

async fn list_playlists(server: &str, format: Option<&str>) -> Result<()> {
    let url = format!("{}/playlists", server);
    let response = reqwest::get(&url)
        .await
        .context("Failed to connect to server")?;

    if !response.status().is_success() {
        anyhow::bail!("Server returned error: {}", response.status());
    }

    let playlists: Vec<Playlist> = response.json().await.context("Failed to parse response")?;

    if let Some(format) = format {
        let template = Template::parse(format, PLAYLIST_FIELDS)?;
        for (idx, playlist) in playlists.iter().enumerate() {
            println!("{}", template.render(|f| playlist_field(playlist, idx, f)));
        }
        return Ok(());
    }

    if playlists.is_empty() {
        println!("No playlists found.");
        return Ok(());
    }

    println!("Playlists ({}):", playlists.len());
    println!("{:-<80}", "");

    for playlist in playlists.iter() {
        println!("📋 {}", playlist.name);
        if let Some(desc) = &playlist.description {
            println!("   Description: {}", desc);
        }
        println!("   Tracks: {}", playlist.tracks.len());
        println!("   ID: {}", playlist.id);
        println!("   Created: {}", playlist.created_at);
        println!("   Updated: {}", playlist.updated_at);
        println!();
    }

    Ok(())
}

async fn create_playlist(server: &str, name: String, description: Option<String>) -> Result<()> {
    let url = format!("{}/playlists", server);
    let client = reqwest::Client::new();

    let body = PlaylistCreate { name, description };

    let response = client
        .post(&url)
        .json(&body)
        .send()
        .await
        .context("Failed to connect to server")?;

    if !response.status().is_success() {
        anyhow::bail!("Server returned error: {}", response.status());
    }

    let playlist: Playlist = response.json().await.context("Failed to parse response")?;

    println!("✓ Playlist created successfully!");
    println!("ID: {}", playlist.id);
    println!("Name: {}", playlist.name);
    if let Some(desc) = &playlist.description {
        println!("Description: {}", desc);
    }

    Ok(())
}

async fn list_playlist_tracks(server: &str, id: &str, format: Option<&str>) -> Result<()> {
    let template = Template::parse(format.unwrap_or(DEFAULT_TRACK_FORMAT), TRACK_FIELDS)?;

    let response = reqwest::get(format!("{}/playlists/{}", server, id))
        .await
        .context("Failed to connect to server")?;
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        anyhow::bail!("Playlist not found");
    }
    if !response.status().is_success() {
        anyhow::bail!("Server returned error: {}", response.status());
    }
    let playlist: Playlist = response.json().await.context("Failed to parse response")?;
    if playlist.tracks.is_empty() {
        return Ok(());
    }

    let response = reqwest::get(format!("{}/tracks", server))
        .await
        .context("Failed to connect to server")?;
    if !response.status().is_success() {
        anyhow::bail!("Server returned error: {}", response.status());
    }
    let tracks: Vec<Track> = response.json().await.context("Failed to parse response")?;
    let by_id: HashMap<&str, &Track> = tracks.iter().map(|t| (t.id.as_str(), t)).collect();

    for (idx, track_id) in playlist.tracks.iter().enumerate() {
        match by_id.get(track_id.as_str()) {
            Some(track) => println!("{}", template.render(|f| track_field(track, idx, f))),
            None => eprintln!("warning: track {} not found in library", track_id),
        }
    }

    Ok(())
}

async fn show_playlist_info(server: &str, id: &str) -> Result<()> {
    let url = format!("{}/playlists/{}", server, id);
    let response = reqwest::get(&url)
        .await
        .context("Failed to connect to server")?;

    if response.status() == reqwest::StatusCode::NOT_FOUND {
        anyhow::bail!("Playlist not found");
    }

    if !response.status().is_success() {
        anyhow::bail!("Server returned error: {}", response.status());
    }

    let playlist: Playlist = response.json().await.context("Failed to parse response")?;

    println!("Playlist Information:");
    println!("{:-<80}", "");
    println!("Name:        {}", playlist.name);
    if let Some(desc) = &playlist.description {
        println!("Description: {}", desc);
    }
    println!("ID:          {}", playlist.id);
    println!("Created:     {}", playlist.created_at);
    println!("Updated:     {}", playlist.updated_at);
    println!("Tracks:      {}", playlist.tracks.len());

    Ok(())
}

async fn handle_daily_command(server: &str, cmd: DailyCommand) -> Result<()> {
    match cmd {
        DailyCommand::List { date, format } => {
            let tracks = fetch_daily_tracks(server, date.as_deref()).await?;
            let template = Template::parse(
                format.as_deref().unwrap_or(DEFAULT_TRACK_FORMAT),
                TRACK_FIELDS,
            )?;
            for (idx, track) in tracks.iter().enumerate() {
                println!("{}", template.render(|f| track_field(track, idx, f)));
            }
            Ok(())
        }
        DailyCommand::Play { date } => {
            let tracks = fetch_daily_tracks(server, date.as_deref()).await?;
            if tracks.is_empty() {
                println!("No tracks found in the library.");
                return Ok(());
            }
            println!("Playing {} daily recommended tracks", tracks.len());
            println!("{:=<80}", "");
            println!();
            play_tracks(server, &tracks).await
        }
    }
}

async fn fetch_daily_tracks(server: &str, date: Option<&str>) -> Result<Vec<Track>> {
    #[derive(Deserialize)]
    struct DailyRecommendations {
        tracks: Vec<Track>,
    }

    let mut request = reqwest::Client::new().get(format!("{}/recommendations/daily", server));
    if let Some(date) = date {
        request = request.query(&[("date", date)]);
    }
    let response = request
        .send()
        .await
        .context("Failed to connect to server")?;
    if response.status() == reqwest::StatusCode::BAD_REQUEST {
        anyhow::bail!("Invalid date, expected YYYY-MM-DD");
    }
    if !response.status().is_success() {
        anyhow::bail!("Server returned error: {}", response.status());
    }

    let daily: DailyRecommendations = response.json().await.context("Failed to parse response")?;
    Ok(daily.tracks)
}

async fn handle_favorite_command(server: &str, cmd: FavoriteCommand) -> Result<()> {
    match cmd {
        FavoriteCommand::List => list_favorite_artists(server).await,
        FavoriteCommand::Add { name } => add_favorite_artist(server, &name).await,
        FavoriteCommand::Remove { name } => remove_favorite_artist(server, &name).await,
    }
}

async fn list_favorite_artists(server: &str) -> Result<()> {
    let url = format!("{}/favorites/artists", server);
    let response = reqwest::get(&url)
        .await
        .context("Failed to connect to server")?;

    if !response.status().is_success() {
        anyhow::bail!("Server returned error: {}", response.status());
    }

    let favorites: Vec<FavoriteArtist> =
        response.json().await.context("Failed to parse response")?;

    if favorites.is_empty() {
        println!("No favorite artists.");
        return Ok(());
    }

    println!("Favorite Artists ({}):", favorites.len());
    println!("{:-<60}", "");
    for fav in favorites {
        println!("  {}", fav.artist_name);
        println!("  Favorited: {}", fav.favorited_at);
        println!();
    }

    Ok(())
}

async fn add_favorite_artist(server: &str, name: &str) -> Result<()> {
    let url = format!("{}/favorites/artists/{}", server, name);
    let client = reqwest::Client::new();

    let response = client
        .put(&url)
        .send()
        .await
        .context("Failed to connect to server")?;

    if response.status() == reqwest::StatusCode::NOT_FOUND {
        anyhow::bail!("Artist not found: {}", name);
    }

    if !response.status().is_success() {
        anyhow::bail!("Server returned error: {}", response.status());
    }

    println!("✓ Added \"{}\" to favorites!", name);

    Ok(())
}

async fn remove_favorite_artist(server: &str, name: &str) -> Result<()> {
    let url = format!("{}/favorites/artists/{}", server, name);
    let client = reqwest::Client::new();

    let response = client
        .delete(&url)
        .send()
        .await
        .context("Failed to connect to server")?;

    if response.status() == reqwest::StatusCode::NOT_FOUND {
        anyhow::bail!("\"{}\" is not in favorites", name);
    }

    if !response.status().is_success() {
        anyhow::bail!("Server returned error: {}", response.status());
    }

    println!("✓ Removed \"{}\" from favorites!", name);

    Ok(())
}

async fn update_playlist(
    server: &str,
    id: &str,
    name: Option<String>,
    description: Option<String>,
) -> Result<()> {
    if name.is_none() && description.is_none() {
        anyhow::bail!("At least one of --name or --description must be provided");
    }

    let url = format!("{}/playlists/{}", server, id);
    let client = reqwest::Client::new();

    let body = PlaylistUpdate {
        name,
        description,
        tracks: None,
    };

    let response = client
        .put(&url)
        .json(&body)
        .send()
        .await
        .context("Failed to connect to server")?;

    if response.status() == reqwest::StatusCode::NOT_FOUND {
        anyhow::bail!("Playlist not found");
    }

    if !response.status().is_success() {
        anyhow::bail!("Server returned error: {}", response.status());
    }

    let playlist: Playlist = response.json().await.context("Failed to parse response")?;

    println!("✓ Playlist updated successfully!");
    println!("Name: {}", playlist.name);
    if let Some(desc) = &playlist.description {
        println!("Description: {}", desc);
    }

    Ok(())
}

async fn delete_playlist(server: &str, id: &str) -> Result<()> {
    let url = format!("{}/playlists/{}", server, id);
    let client = reqwest::Client::new();

    let response = client
        .delete(&url)
        .send()
        .await
        .context("Failed to connect to server")?;

    if response.status() == reqwest::StatusCode::NOT_FOUND {
        anyhow::bail!("Playlist not found");
    }

    if !response.status().is_success() {
        anyhow::bail!("Server returned error: {}", response.status());
    }

    println!("✓ Playlist deleted successfully!");

    Ok(())
}

async fn add_tracks_to_playlist(
    server: &str,
    playlist_id: &str,
    track_ids: Vec<String>,
) -> Result<()> {
    // Get current playlist
    let url = format!("{}/playlists/{}", server, playlist_id);
    let response = reqwest::get(&url)
        .await
        .context("Failed to connect to server")?;

    if response.status() == reqwest::StatusCode::NOT_FOUND {
        anyhow::bail!("Playlist not found");
    }

    let mut playlist: Playlist = response.json().await.context("Failed to parse response")?;

    // Add new tracks (avoid duplicates)
    let mut added = 0;
    for track_id in track_ids {
        if !playlist.tracks.contains(&track_id) {
            playlist.tracks.push(track_id);
            added += 1;
        }
    }

    if added == 0 {
        println!("No new tracks added (all tracks already in playlist)");
        return Ok(());
    }

    // Update playlist
    let client = reqwest::Client::new();
    let body = PlaylistUpdate {
        name: None,
        description: None,
        tracks: Some(playlist.tracks),
    };

    let response = client
        .put(&url)
        .json(&body)
        .send()
        .await
        .context("Failed to update playlist")?;

    if !response.status().is_success() {
        anyhow::bail!("Server returned error: {}", response.status());
    }

    println!("✓ Added {} track(s) to playlist!", added);

    Ok(())
}

async fn remove_tracks_from_playlist(
    server: &str,
    playlist_id: &str,
    track_ids: Vec<String>,
) -> Result<()> {
    // Get current playlist
    let url = format!("{}/playlists/{}", server, playlist_id);
    let response = reqwest::get(&url)
        .await
        .context("Failed to connect to server")?;

    if response.status() == reqwest::StatusCode::NOT_FOUND {
        anyhow::bail!("Playlist not found");
    }

    let mut playlist: Playlist = response.json().await.context("Failed to parse response")?;

    // Remove tracks
    let original_count = playlist.tracks.len();
    playlist.tracks.retain(|id| !track_ids.contains(id));
    let removed = original_count - playlist.tracks.len();

    if removed == 0 {
        println!("No tracks removed (tracks not found in playlist)");
        return Ok(());
    }

    // Update playlist
    let client = reqwest::Client::new();
    let body = PlaylistUpdate {
        name: None,
        description: None,
        tracks: Some(playlist.tracks),
    };

    let response = client
        .put(&url)
        .json(&body)
        .send()
        .await
        .context("Failed to update playlist")?;

    if !response.status().is_success() {
        anyhow::bail!("Server returned error: {}", response.status());
    }

    println!("✓ Removed {} track(s) from playlist!", removed);

    Ok(())
}

async fn play_playlist(server: &str, id: &str) -> Result<()> {
    // Get playlist
    let url = format!("{}/playlists/{}", server, id);
    let response = reqwest::get(&url)
        .await
        .context("Failed to connect to server")?;

    if response.status() == reqwest::StatusCode::NOT_FOUND {
        anyhow::bail!("Playlist not found");
    }

    let playlist: Playlist = response.json().await.context("Failed to parse response")?;

    if playlist.tracks.is_empty() {
        println!("Playlist is empty");
        return Ok(());
    }

    println!("Playing playlist: {}", playlist.name);
    if let Some(desc) = &playlist.description {
        println!("Description: {}", desc);
    }
    println!("Tracks: {}", playlist.tracks.len());
    println!("{:=<80}", "");
    println!();

    // Create audio output stream once for all tracks
    let (_stream, stream_handle) =
        OutputStream::try_default().context("Failed to initialize audio output")?;

    let sink = Sink::try_new(&stream_handle).context("Failed to create audio sink")?;

    // Play each track
    for (idx, track_id) in playlist.tracks.iter().enumerate() {
        // Fetch track info
        let track_url = format!("{}/tracks/{}", server, track_id);
        match reqwest::get(&track_url).await {
            Ok(track_response) if track_response.status().is_success() => {
                if let Ok(track) = track_response.json::<Track>().await {
                    println!("[{}/{}] Now Playing:", idx + 1, playlist.tracks.len());
                    println!("  Title:  {}", track.title.as_deref().unwrap_or("Unknown"));
                    println!("  Artist: {}", track.artist.as_deref().unwrap_or("Unknown"));
                    println!("  Album:  {}", track.album.as_deref().unwrap_or("Unknown"));

                    // Stream the audio
                    let stream_url = format!("{}/stream/{}", server, track_id);

                    match reqwest::get(&stream_url).await {
                        Ok(response) => {
                            if let Ok(audio_data) = response.bytes().await {
                                let cursor = Cursor::new(audio_data.to_vec());
                                if let Ok(source) = Decoder::new(cursor) {
                                    sink.append(source);
                                    println!("  ▶️  Playing...");
                                } else {
                                    println!("  ⚠️  Failed to decode audio");
                                }
                            } else {
                                println!("  ⚠️  Failed to download audio");
                            }
                        }
                        Err(e) => {
                            println!("  ⚠️  Failed to stream: {}", e);
                        }
                    }
                } else {
                    println!(
                        "[{}/{}] ⚠️  Track {} (invalid metadata)",
                        idx + 1,
                        playlist.tracks.len(),
                        track_id
                    );
                }
            }
            _ => {
                println!(
                    "[{}/{}] ⚠️  Track {} not found",
                    idx + 1,
                    playlist.tracks.len(),
                    track_id
                );
            }
        }

        // Wait a bit for the track to start before queuing next
        tokio::time::sleep(Duration::from_millis(100)).await;
        println!();
    }

    println!("All tracks queued. Playing... (Press Ctrl+C to stop)");

    // Wait for all playback to finish
    sink.sleep_until_end();

    println!("\n✓ Playback finished");

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_track() -> Track {
        Track {
            id: "abc".into(),
            path: "/music/a/song.flac".into(),
            title: Some("Song".into()),
            artist: None,
            album: Some("Album".into()),
            album_artist: None,
            genre: None,
            year: None,
            track_number: None,
            disc_number: None,
            composer: None,
            duration_secs: Some(125),
            file_size: 1,
            play_count: 3,
            has_cover: false,
            has_lyrics: true,
        }
    }

    #[test]
    fn template_renders_fields_case_insensitively() {
        let t = Template::parse("{{.FullPath}} {{ .title }}|{{.Duration}}\\t{{.file_name}}", TRACK_FIELDS)
            .unwrap();
        let out = t.render(|f| track_field(&sample_track(), 0, f));
        assert_eq!(out, "/music/a/song.flac Song|02:05\tsong.flac");
    }

    #[test]
    fn default_track_format_is_tab_separated() {
        let t = Template::parse(DEFAULT_TRACK_FORMAT, TRACK_FIELDS).unwrap();
        assert_eq!(
            t.render(|f| track_field(&sample_track(), 0, f)),
            "Song\t\tAlbum"
        );
    }

    #[test]
    fn template_rejects_bad_input() {
        let err = Template::parse("{{.Tititle}}", TRACK_FIELDS).unwrap_err();
        assert!(err.to_string().contains("Unknown field"));
        assert!(Template::parse("{{.Title", TRACK_FIELDS).is_err());
        assert!(Template::parse("{{Title}}", TRACK_FIELDS).is_err());
    }
}
