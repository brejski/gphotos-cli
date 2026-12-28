use crate::auth::{config_dir, Session};
use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

const UPLOAD_URL: &str = "https://photoslibrary.googleapis.com/v1/uploads";
const ALBUMS_URL: &str = "https://photoslibrary.googleapis.com/v1/albums";
const BATCH_CREATE_URL: &str = "https://photoslibrary.googleapis.com/v1/mediaItems:batchCreate";

/// Google Photos Library API client over an authenticated session.
pub struct Api {
    session: Session,
    /// title -> albumId, remembered across runs (appendonly scope can't list).
    album_cache: HashMap<String, String>,
}

impl Api {
    pub fn new(session: Session) -> Result<Self> {
        Ok(Api {
            session,
            album_cache: load_album_cache(),
        })
    }

    /// Upload a file's bytes, returning Google's opaque upload token.
    pub fn upload_bytes(&mut self, path: &Path) -> Result<String> {
        let bytes = fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        let filename = path
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "photo".to_string());
        let mime = mime_for(path);
        let token = self.session.access_token()?;

        let resp = self
            .session
            .http()
            .post(UPLOAD_URL)
            .bearer_auth(token)
            .header("Content-Type", "application/octet-stream")
            .header("X-Goog-Upload-Content-Type", mime)
            .header("X-Goog-Upload-Protocol", "raw")
            .header("X-Goog-Upload-File-Name", filename)
            .body(bytes)
            .send()?;

        if !resp.status().is_success() {
            bail!("upload failed ({}): {}", resp.status(), resp.text().unwrap_or_default());
        }
        let upload_token = resp.text()?;
        if upload_token.trim().is_empty() {
            bail!("empty upload token returned");
        }
        Ok(upload_token)
    }

    /// Return the album id for `title`, creating the album if we haven't before.
    pub fn get_or_create_album(&mut self, title: &str) -> Result<String> {
        if let Some(id) = self.album_cache.get(title) {
            return Ok(id.clone());
        }

        let token = self.session.access_token()?;
        let body = serde_json::json!({ "album": { "title": title } });
        let resp = self
            .session
            .http()
            .post(ALBUMS_URL)
            .bearer_auth(token)
            .json(&body)
            .send()?;
        if !resp.status().is_success() {
            bail!(
                "creating album {:?} failed ({}): {}",
                title,
                resp.status(),
                resp.text().unwrap_or_default()
            );
        }
        let created: Album = resp.json()?;
        let id = created.id.ok_or_else(|| anyhow!("album response had no id"))?;
        println!("  created album");
        self.album_cache.insert(title.to_string(), id.clone());
        save_album_cache(&self.album_cache);
        Ok(id)
    }

    /// Register already-uploaded bytes as media items inside an album.
    /// Returns a per-item success flag, aligned to `items`. Max 50 per call.
    pub fn batch_create(&mut self, album_id: &str, items: &[(String, String)]) -> Result<Vec<bool>> {
        let new_items: Vec<serde_json::Value> = items
            .iter()
            .map(|(name, token)| {
                serde_json::json!({
                    "simpleMediaItem": { "fileName": name, "uploadToken": token }
                })
            })
            .collect();

        let body = serde_json::json!({
            "albumId": album_id,
            "newMediaItems": new_items,
        });

        let token = self.session.access_token()?;
        let resp = self
            .session
            .http()
            .post(BATCH_CREATE_URL)
            .bearer_auth(token)
            .json(&body)
            .send()?;
        if !resp.status().is_success() {
            bail!(
                "batchCreate failed ({}): {}",
                resp.status(),
                resp.text().unwrap_or_default()
            );
        }

        let parsed: BatchCreateResponse = resp.json()?;
        // Google returns results in request order; map each back to its item.
        let mut flags = Vec::with_capacity(items.len());
        for (i, r) in parsed.new_media_item_results.iter().enumerate() {
            let good = r.status.as_ref().map(|s| s.is_ok()).unwrap_or(false);
            if !good {
                let name = items.get(i).map(|(n, _)| n.as_str()).unwrap_or("item");
                let msg = r
                    .status
                    .as_ref()
                    .and_then(|s| s.message.clone())
                    .unwrap_or_default();
                eprintln!("  not added: {name}: {msg}");
            }
            flags.push(good);
        }
        // Be defensive if Google returned fewer results than we sent.
        while flags.len() < items.len() {
            flags.push(false);
        }
        Ok(flags)
    }
}

#[derive(Deserialize)]
struct Album {
    id: Option<String>,
}

#[derive(Deserialize)]
struct BatchCreateResponse {
    #[serde(rename = "newMediaItemResults", default)]
    new_media_item_results: Vec<NewMediaItemResult>,
}

#[derive(Deserialize)]
struct NewMediaItemResult {
    status: Option<Status>,
}

#[derive(Deserialize)]
struct Status {
    /// Absent or 0 means OK in Google's rpc Status.
    #[serde(default)]
    code: Option<i64>,
    #[serde(default)]
    message: Option<String>,
}

impl Status {
    fn is_ok(&self) -> bool {
        match self.code {
            None => true,
            Some(0) => true,
            _ => false,
        }
    }
}

fn mime_for(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .as_deref()
    {
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("png") => "image/png",
        Some("gif") => "image/gif",
        Some("bmp") => "image/bmp",
        Some("tif") | Some("tiff") => "image/tiff",
        Some("webp") => "image/webp",
        Some("heic") => "image/heic",
        Some("heif") => "image/heif",
        Some("avif") => "image/avif",
        Some("dng") => "image/x-adobe-dng",
        Some("mp4") => "video/mp4",
        Some("mov") => "video/quicktime",
        Some("m4v") => "video/x-m4v",
        Some("avi") => "video/x-msvideo",
        Some("mkv") => "video/x-matroska",
        Some("3gp") => "video/3gpp",
        Some("webm") => "video/webm",
        _ => "application/octet-stream",
    }
}

#[derive(Serialize, Deserialize, Default)]
struct AlbumCacheFile {
    albums: HashMap<String, String>,
}

fn album_cache_path() -> Option<PathBuf> {
    config_dir().ok().map(|d| d.join("albums.json"))
}

fn load_album_cache() -> HashMap<String, String> {
    if let Some(path) = album_cache_path() {
        if let Ok(text) = fs::read_to_string(path) {
            if let Ok(parsed) = serde_json::from_str::<AlbumCacheFile>(&text) {
                return parsed.albums;
            }
        }
    }
    HashMap::new()
}

fn save_album_cache(cache: &HashMap<String, String>) {
    if let Some(path) = album_cache_path() {
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let file = AlbumCacheFile {
            albums: cache.clone(),
        };
        if let Ok(bytes) = serde_json::to_vec_pretty(&file) {
            let _ = fs::write(path, bytes);
        }
    }
}
