use anyhow::Result;
use chrono::{DateTime, Local, NaiveDateTime, TimeZone};
use std::fs;
use std::io::BufReader;
use std::path::{Path, PathBuf};

/// A picture (or video) found on disk, with the time it was taken.
pub struct Photo {
    pub path: PathBuf,
    pub taken: DateTime<Local>,
}

const IMAGE_EXTS: &[&str] = &[
    "jpg", "jpeg", "png", "gif", "bmp", "tif", "tiff", "webp", "heic", "heif", "avif", "dng",
];
const VIDEO_EXTS: &[&str] = &["mp4", "mov", "m4v", "avi", "mkv", "3gp", "webm"];

fn is_media(path: &Path) -> bool {
    match path.extension().and_then(|e| e.to_str()) {
        Some(ext) => {
            let ext = ext.to_ascii_lowercase();
            IMAGE_EXTS.contains(&ext.as_str()) || VIDEO_EXTS.contains(&ext.as_str())
        }
        None => false,
    }
}

/// Walk `root`, returning every supported picture/video file with a timestamp.
pub fn scan(root: &Path, recursive: bool) -> Result<Vec<Photo>> {
    let mut out = Vec::new();
    walk(root, recursive, &mut out)?;
    Ok(out)
}

fn walk(dir: &Path, recursive: bool, out: &mut Vec<Photo>) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let ft = entry.file_type()?;
        if ft.is_dir() {
            if recursive {
                walk(&path, recursive, out)?;
            }
        } else if ft.is_file() && is_media(&path) {
            let taken = photo_time(&path);
            out.push(Photo { path, taken });
        }
    }
    Ok(())
}

/// Best-effort capture time: EXIF DateTimeOriginal if present, else file mtime,
/// else now.
fn photo_time(path: &Path) -> DateTime<Local> {
    if let Some(dt) = exif_time(path) {
        return dt;
    }
    if let Ok(meta) = fs::metadata(path) {
        if let Ok(modified) = meta.modified() {
            let dt: DateTime<Local> = modified.into();
            return dt;
        }
    }
    Local::now()
}

fn exif_time(path: &Path) -> Option<DateTime<Local>> {
    let file = fs::File::open(path).ok()?;
    let mut reader = BufReader::new(file);
    let exif = exif::Reader::new()
        .read_from_container(&mut reader)
        .ok()?;

    // Prefer when the shot was taken; fall back to other EXIF date tags.
    let tags = [
        exif::Tag::DateTimeOriginal,
        exif::Tag::DateTimeDigitized,
        exif::Tag::DateTime,
    ];
    for tag in tags {
        if let Some(field) = exif.get_field(tag, exif::In::PRIMARY) {
            let value = field.display_value().to_string();
            // EXIF format: "YYYY:MM:DD HH:MM:SS"
            if let Ok(naive) = NaiveDateTime::parse_from_str(&value, "%Y:%m:%d %H:%M:%S") {
                if let Some(dt) = Local.from_local_datetime(&naive).single() {
                    return Some(dt);
                }
            }
        }
    }
    None
}
