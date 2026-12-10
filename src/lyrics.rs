pub mod fetcher;
pub mod music_search_provider;
pub mod providers;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePool, SqlitePoolOptions};
use std::path::Path;
use std::str::FromStr;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Lyric {
    pub track_id: String,
    pub content: String,
    pub format: LyricFormat,
    pub language: Option<String>,
    pub source: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    /// Companion texts of the original lyrics (translation, romanization).
    #[serde(default)]
    pub variants: Vec<LyricVariant>,
}

/// Kind of companion text stored alongside a track's original lyrics.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum LyricVariantKind {
    Translation,
    Romanization,
}

impl LyricVariantKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            LyricVariantKind::Translation => "translation",
            LyricVariantKind::Romanization => "romanization",
        }
    }

    pub fn from_str(s: &str) -> Option<Self> {
        match s {
            "translation" => Some(LyricVariantKind::Translation),
            "romanization" => Some(LyricVariantKind::Romanization),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LyricVariant {
    pub kind: LyricVariantKind,
    pub content: String,
    pub format: LyricFormat,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum LyricFormat {
    Plain,
    Lrc, // Standard LRC (Lyrics) format with line-level timestamps
    #[serde(rename = "lrc_word")]
    LrcWord, // Extended LRC format with word-level timestamps
}

impl LyricFormat {
    pub fn as_str(&self) -> &'static str {
        match self {
            LyricFormat::Plain => "plain",
            LyricFormat::Lrc => "lrc",
            LyricFormat::LrcWord => "lrc_word",
        }
    }

    pub fn from_str(s: &str) -> Self {
        match s.to_lowercase().as_str() {
            "lrc" => LyricFormat::Lrc,
            "lrc_word" | "lrcword" | "word" | "extended" => LyricFormat::LrcWord,
            _ => LyricFormat::Plain,
        }
    }

    /// Detect format from content automatically
    pub fn detect_from_content(content: &str) -> Self {
        // Check for word-level timing pattern: word(offset,duration)
        if content.contains("(") && content.contains(",") && content.contains(")") {
            // Look for pattern like: word(123,456)
            let word_timing_regex = regex::Regex::new(r"\S\s?\(\d+,\d+\)").unwrap();
            if word_timing_regex.is_match(content) {
                return LyricFormat::LrcWord;
            }
        }

        // Check for standard LRC timing pattern: [mm:ss.xx] or [offset,duration]
        if content.contains("[") && (content.contains(":") || content.contains(",")) {
            // Look for patterns like [00:12.34] or [12345,6789]
            let lrc_regex = regex::Regex::new(r"\[\d+:\d{2}\.\d{2,3}\]|\[\d+,\d+\]").unwrap();
            if lrc_regex.is_match(content) {
                // It's LRC format, but check if it has word-level timing
                let word_timing_regex = regex::Regex::new(r"\S\s?\(\d+,\d+\)").unwrap();
                if word_timing_regex.is_match(content) {
                    return LyricFormat::LrcWord;
                }
                return LyricFormat::Lrc;
            }
        }

        // Default to plain text
        LyricFormat::Plain
    }
}

#[derive(Debug, Clone)]
pub struct LyricDatabase {
    pool: SqlitePool,
}

impl LyricDatabase {
    /// Create a new lyric database connection
    pub async fn new<P: AsRef<Path>>(db_path: P) -> Result<Self> {
        let db_path = db_path.as_ref();

        // Create parent directory if it doesn't exist
        if let Some(parent) = db_path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }

        let connection_string = format!("sqlite:{}", db_path.display());
        let options = SqliteConnectOptions::from_str(&connection_string)?.create_if_missing(true);

        let pool = SqlitePoolOptions::new()
            .max_connections(5)
            .connect_with(options)
            .await
            .context("Failed to connect to lyrics database")?;

        let db = Self { pool };
        db.initialize().await?;

        Ok(db)
    }

    /// Initialize database schema
    async fn initialize(&self) -> Result<()> {
        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS lyrics (
                track_id TEXT PRIMARY KEY,
                content TEXT NOT NULL,
                format TEXT NOT NULL,
                language TEXT,
                source TEXT,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            )
            "#,
        )
        .execute(&self.pool)
        .await
        .context("Failed to create lyrics table")?;

        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS lyric_variants (
                track_id TEXT NOT NULL,
                kind TEXT NOT NULL,
                content TEXT NOT NULL,
                format TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                PRIMARY KEY (track_id, kind)
            )
            "#,
        )
        .execute(&self.pool)
        .await
        .context("Failed to create lyric_variants table")?;

        Ok(())
    }

    /// Save or update lyrics for a track
    pub async fn save_lyric(
        &self,
        track_id: &str,
        content: String,
        format: LyricFormat,
        language: Option<String>,
        source: Option<String>,
    ) -> Result<Lyric> {
        let now = chrono::Utc::now().to_rfc3339();

        sqlx::query(
            r#"
            INSERT INTO lyrics (track_id, content, format, language, source, created_at, updated_at)
            VALUES (?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(track_id) DO UPDATE SET
                content = excluded.content,
                format = excluded.format,
                language = excluded.language,
                source = excluded.source,
                updated_at = excluded.updated_at
            "#,
        )
        .bind(track_id)
        .bind(&content)
        .bind(format.as_str())
        .bind(&language)
        .bind(&source)
        .bind(&now)
        .bind(&now)
        .execute(&self.pool)
        .await
        .context("Failed to save lyric")?;

        Ok(Lyric {
            track_id: track_id.to_string(),
            content,
            format,
            language,
            source,
            created_at: now.clone(),
            updated_at: now,
            variants: self.get_variants(track_id).await?,
        })
    }

    /// Replace all variants of a track's lyrics. Variants with blank content are dropped.
    pub async fn set_variants(&self, track_id: &str, variants: &[LyricVariant]) -> Result<()> {
        let now = chrono::Utc::now().to_rfc3339();
        let mut tx = self.pool.begin().await?;

        sqlx::query("DELETE FROM lyric_variants WHERE track_id = ?")
            .bind(track_id)
            .execute(&mut *tx)
            .await
            .context("Failed to clear lyric variants")?;

        for variant in variants.iter().filter(|v| !v.content.trim().is_empty()) {
            sqlx::query(
                r#"
                INSERT INTO lyric_variants (track_id, kind, content, format, updated_at)
                VALUES (?, ?, ?, ?, ?)
                ON CONFLICT(track_id, kind) DO UPDATE SET
                    content = excluded.content,
                    format = excluded.format,
                    updated_at = excluded.updated_at
                "#,
            )
            .bind(track_id)
            .bind(variant.kind.as_str())
            .bind(&variant.content)
            .bind(variant.format.as_str())
            .bind(&now)
            .execute(&mut *tx)
            .await
            .context("Failed to save lyric variant")?;
        }

        tx.commit().await?;
        Ok(())
    }

    /// Get the variants of a track's lyrics, translation first.
    pub async fn get_variants(&self, track_id: &str) -> Result<Vec<LyricVariant>> {
        let rows = sqlx::query_as::<_, (String, String, String)>(
            r#"
            SELECT kind, content, format FROM lyric_variants
            WHERE track_id = ?
            ORDER BY kind DESC
            "#,
        )
        .bind(track_id)
        .fetch_all(&self.pool)
        .await
        .context("Failed to fetch lyric variants")?;

        Ok(rows
            .into_iter()
            .filter_map(|(kind, content, format)| {
                Some(LyricVariant {
                    kind: LyricVariantKind::from_str(&kind)?,
                    content,
                    format: LyricFormat::from_str(&format),
                })
            })
            .collect())
    }

    /// Get lyrics for a specific track
    pub async fn get_lyric(&self, track_id: &str) -> Result<Option<Lyric>> {
        let row = sqlx::query_as::<
            _,
            (
                String,
                String,
                String,
                Option<String>,
                Option<String>,
                String,
                String,
            ),
        >(
            r#"
            SELECT track_id, content, format, language, source, created_at, updated_at
            FROM lyrics
            WHERE track_id = ?
            "#,
        )
        .bind(track_id)
        .fetch_optional(&self.pool)
        .await
        .context("Failed to fetch lyric")?;

        let Some((track_id, content, format, language, source, created_at, updated_at)) = row
        else {
            return Ok(None);
        };

        Ok(Some(Lyric {
            variants: self.get_variants(&track_id).await?,
            track_id,
            content,
            format: LyricFormat::from_str(&format),
            language,
            source,
            created_at,
            updated_at,
        }))
    }

    /// Delete lyrics for a track
    pub async fn delete_lyric(&self, track_id: &str) -> Result<bool> {
        sqlx::query("DELETE FROM lyric_variants WHERE track_id = ?")
            .bind(track_id)
            .execute(&self.pool)
            .await
            .context("Failed to delete lyric variants")?;

        let result = sqlx::query(
            r#"
            DELETE FROM lyrics
            WHERE track_id = ?
            "#,
        )
        .bind(track_id)
        .execute(&self.pool)
        .await
        .context("Failed to delete lyric")?;

        Ok(result.rows_affected() > 0)
    }

    /// Check if a track has lyrics
    pub async fn has_lyric(&self, track_id: &str) -> Result<bool> {
        let count: (i64,) = sqlx::query_as(
            r#"
            SELECT COUNT(*) FROM lyrics WHERE track_id = ?
            "#,
        )
        .bind(track_id)
        .fetch_one(&self.pool)
        .await
        .context("Failed to check lyric existence")?;

        Ok(count.0 > 0)
    }

    /// Get all track IDs that have lyrics
    pub async fn get_tracks_with_lyrics(&self) -> Result<Vec<String>> {
        let rows = sqlx::query_as::<_, (String,)>(
            r#"
            SELECT track_id FROM lyrics ORDER BY updated_at DESC
            "#,
        )
        .fetch_all(&self.pool)
        .await
        .context("Failed to fetch tracks with lyrics")?;

        Ok(rows.into_iter().map(|(id,)| id).collect())
    }

    /// Get statistics about lyrics in the database
    pub async fn get_stats(&self) -> Result<LyricStats> {
        let (total_lyrics,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM lyrics")
            .fetch_one(&self.pool)
            .await?;

        let (lrc_count,): (i64,) =
            sqlx::query_as("SELECT COUNT(*) FROM lyrics WHERE format = 'lrc'")
                .fetch_one(&self.pool)
                .await?;

        Ok(LyricStats {
            total_lyrics: total_lyrics as usize,
            lrc_format_count: lrc_count as usize,
            plain_format_count: (total_lyrics - lrc_count) as usize,
        })
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct LyricStats {
    pub total_lyrics: usize,
    pub lrc_format_count: usize,
    pub plain_format_count: usize,
}

#[derive(Debug, Deserialize)]
pub struct LyricUpload {
    pub content: String,
    #[serde(default)]
    pub format: Option<String>,
    pub language: Option<String>,
    pub source: Option<String>,
    /// When present, replaces the stored variants (an empty list clears them);
    /// when absent, stored variants are left untouched.
    #[serde(default)]
    pub variants: Option<Vec<LyricVariant>>,
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn make_db() -> (LyricDatabase, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let db = LyricDatabase::new(dir.path().join("lyrics.db"))
            .await
            .unwrap();
        (db, dir)
    }

    #[tokio::test]
    async fn crud_save_get_delete() {
        let (db, _dir) = make_db().await;

        // Initially empty
        assert!(db.get_lyric("track1").await.unwrap().is_none());
        assert!(!db.has_lyric("track1").await.unwrap());

        // Save
        let lyric = db
            .save_lyric(
                "track1",
                "Hello world".into(),
                LyricFormat::Plain,
                Some("en".into()),
                Some("manual".into()),
            )
            .await
            .unwrap();
        assert_eq!(lyric.track_id, "track1");
        assert_eq!(lyric.content, "Hello world");
        assert_eq!(lyric.format, LyricFormat::Plain);
        assert_eq!(lyric.language.as_deref(), Some("en"));
        assert_eq!(lyric.source.as_deref(), Some("manual"));

        // Get
        let fetched = db.get_lyric("track1").await.unwrap().unwrap();
        assert_eq!(fetched.content, "Hello world");
        assert_eq!(fetched.format, LyricFormat::Plain);
        assert_eq!(fetched.language.as_deref(), Some("en"));

        // has_lyric
        assert!(db.has_lyric("track1").await.unwrap());

        // Delete
        assert!(db.delete_lyric("track1").await.unwrap());
        assert!(db.get_lyric("track1").await.unwrap().is_none());
        assert!(!db.has_lyric("track1").await.unwrap());

        // Delete non-existent returns false
        assert!(!db.delete_lyric("track1").await.unwrap());
    }

    #[tokio::test]
    async fn overwrite_existing_lyric() {
        let (db, _dir) = make_db().await;

        db.save_lyric("t1", "first".into(), LyricFormat::Plain, None, None)
            .await
            .unwrap();

        // Overwrite with new content and format
        let updated = db
            .save_lyric(
                "t1",
                "[00:01.00]second".into(),
                LyricFormat::Lrc,
                Some("zh".into()),
                Some("netease".into()),
            )
            .await
            .unwrap();
        assert_eq!(updated.content, "[00:01.00]second");
        assert_eq!(updated.format, LyricFormat::Lrc);

        let fetched = db.get_lyric("t1").await.unwrap().unwrap();
        assert_eq!(fetched.content, "[00:01.00]second");
        assert_eq!(fetched.format, LyricFormat::Lrc);
        assert_eq!(fetched.language.as_deref(), Some("zh"));
        assert_eq!(fetched.source.as_deref(), Some("netease"));
    }

    #[tokio::test]
    async fn get_tracks_with_lyrics_ordering() {
        let (db, _dir) = make_db().await;

        db.save_lyric("a", "lyrics a".into(), LyricFormat::Plain, None, None)
            .await
            .unwrap();
        db.save_lyric("b", "lyrics b".into(), LyricFormat::Lrc, None, None)
            .await
            .unwrap();
        db.save_lyric("c", "lyrics c".into(), LyricFormat::LrcWord, None, None)
            .await
            .unwrap();

        let ids = db.get_tracks_with_lyrics().await.unwrap();
        assert_eq!(ids.len(), 3);
        // All three present (ordering is by updated_at DESC, all nearly simultaneous)
        assert!(ids.contains(&"a".to_string()));
        assert!(ids.contains(&"b".to_string()));
        assert!(ids.contains(&"c".to_string()));
    }

    #[tokio::test]
    async fn get_stats_counts() {
        let (db, _dir) = make_db().await;

        let stats = db.get_stats().await.unwrap();
        assert_eq!(stats.total_lyrics, 0);

        db.save_lyric("t1", "plain".into(), LyricFormat::Plain, None, None)
            .await
            .unwrap();
        db.save_lyric(
            "t2",
            "[00:01.00]lrc".into(),
            LyricFormat::Lrc,
            None,
            None,
        )
        .await
        .unwrap();
        db.save_lyric("t3", "more plain".into(), LyricFormat::Plain, None, None)
            .await
            .unwrap();

        let stats = db.get_stats().await.unwrap();
        assert_eq!(stats.total_lyrics, 3);
        assert_eq!(stats.lrc_format_count, 1);
        // Note: plain_format_count includes LrcWord since the code does total - lrc
        assert_eq!(stats.plain_format_count, 2);
    }

    fn variant(kind: LyricVariantKind, content: &str) -> LyricVariant {
        LyricVariant {
            kind,
            content: content.into(),
            format: LyricFormat::Lrc,
        }
    }

    #[tokio::test]
    async fn variants_roundtrip_with_lyric() {
        let (db, _dir) = make_db().await;
        db.save_lyric("t1", "orig".into(), LyricFormat::Lrc, None, None)
            .await
            .unwrap();
        assert!(db.get_lyric("t1").await.unwrap().unwrap().variants.is_empty());

        let variants = vec![
            variant(LyricVariantKind::Romanization, "[00:01.00]yo ru"),
            variant(LyricVariantKind::Translation, "[00:01.00]夜"),
        ];
        db.set_variants("t1", &variants).await.unwrap();

        let fetched = db.get_lyric("t1").await.unwrap().unwrap();
        assert_eq!(fetched.variants.len(), 2);
        assert_eq!(fetched.variants[0].kind, LyricVariantKind::Translation);
        assert_eq!(fetched.variants[1].content, "[00:01.00]yo ru");
    }

    #[tokio::test]
    async fn set_variants_replaces_and_skips_blank() {
        let (db, _dir) = make_db().await;
        db.set_variants(
            "t1",
            &[
                variant(LyricVariantKind::Translation, "a"),
                variant(LyricVariantKind::Romanization, "b"),
            ],
        )
        .await
        .unwrap();

        db.set_variants(
            "t1",
            &[
                variant(LyricVariantKind::Translation, "c"),
                variant(LyricVariantKind::Romanization, "  \n"),
            ],
        )
        .await
        .unwrap();

        let variants = db.get_variants("t1").await.unwrap();
        assert_eq!(variants.len(), 1);
        assert_eq!(variants[0].content, "c");

        db.set_variants("t1", &[]).await.unwrap();
        assert!(db.get_variants("t1").await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn resaving_lyric_keeps_variants_and_delete_removes_them() {
        let (db, _dir) = make_db().await;
        db.save_lyric("t1", "one".into(), LyricFormat::Plain, None, None)
            .await
            .unwrap();
        db.set_variants("t1", &[variant(LyricVariantKind::Translation, "tr")])
            .await
            .unwrap();

        let resaved = db
            .save_lyric("t1", "two".into(), LyricFormat::Plain, None, None)
            .await
            .unwrap();
        assert_eq!(resaved.variants.len(), 1);

        assert!(db.delete_lyric("t1").await.unwrap());
        assert!(db.get_variants("t1").await.unwrap().is_empty());
    }
}
