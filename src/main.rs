mod auth;
mod photos;
mod scan;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "gphotos-cli",
    version,
    about = "Upload a folder of photos to Google Photos, grouped by time into albums"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Authenticate with Google in a browser and cache the token.
    Login,
    /// Forget the cached token (and remembered albums).
    Logout,
    /// Upload every picture in a folder, grouping them into albums by time.
    Upload {
        /// Folder containing the pictures.
        folder: PathBuf,

        /// How to group photos into albums.
        #[arg(long, value_enum, default_value_t = Granularity::Day)]
        by: Granularity,

        /// Text placed in front of every album name, e.g. "Trip".
        #[arg(long, default_value = "")]
        album_prefix: String,

        /// Also scan sub-folders.
        #[arg(long)]
        recursive: bool,

        /// Show what would be done without uploading anything.
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Copy, Clone, ValueEnum)]
enum Granularity {
    Day,
    Month,
    Year,
}

impl Granularity {
    /// Build the per-photo album key from its timestamp.
    fn key(&self, dt: &chrono::DateTime<chrono::Local>) -> String {
        use chrono::Datelike;
        match self {
            Granularity::Day => format!("{:04}-{:02}-{:02}", dt.year(), dt.month(), dt.day()),
            Granularity::Month => format!("{:04}-{:02}", dt.year(), dt.month()),
            Granularity::Year => format!("{:04}", dt.year()),
        }
    }
}

fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Command::Login => {
            auth::login()?;
            println!("Logged in. Token cached in {}", auth::config_dir()?.display());
        }
        Command::Logout => {
            auth::logout()?;
            println!("Logged out.");
        }
        Command::Upload {
            folder,
            by,
            album_prefix,
            recursive,
            dry_run,
        } => upload(folder, by, album_prefix, recursive, dry_run)?,
    }
    Ok(())
}

fn upload(
    folder: PathBuf,
    by: Granularity,
    album_prefix: String,
    recursive: bool,
    dry_run: bool,
) -> Result<()> {
    if !folder.is_dir() {
        anyhow::bail!("{} is not a directory", folder.display());
    }

    println!("Scanning {} ...", folder.display());
    let mut photos = scan::scan(&folder, recursive)?;
    if photos.is_empty() {
        println!("No pictures found.");
        return Ok(());
    }
    photos.sort_by(|a, b| a.taken.cmp(&b.taken));

    // Group photos by their album key.
    let mut groups: BTreeMap<String, Vec<scan::Photo>> = BTreeMap::new();
    for p in photos {
        let key = by.key(&p.taken);
        let title = if album_prefix.is_empty() {
            key
        } else {
            format!("{album_prefix} {key}")
        };
        groups.entry(title).or_default().push(p);
    }

    println!(
        "Found {} picture(s) in {} album group(s).",
        groups.values().map(Vec::len).sum::<usize>(),
        groups.len()
    );

    if dry_run {
        for (title, items) in &groups {
            println!("\n[{}] ({} photos)", title, items.len());
            for p in items {
                println!("    {}", p.path.display());
            }
        }
        println!("\nDry run — nothing was uploaded.");
        return Ok(());
    }

    let session = auth::Session::load().context(
        "not logged in — run `gphotos-cli login` first (and set up credentials, see README)",
    )?;
    let mut api = photos::Api::new(session)?;

    let mut uploaded = 0usize;
    let mut failed = 0usize;

    for (title, items) in &groups {
        println!("\nAlbum \"{}\" ({} photos)", title, items.len());
        let album_id = api.get_or_create_album(title)?;

        // Upload bytes first, collecting an upload token per file.
        let mut tokens: Vec<(String, String)> = Vec::new();
        for p in items {
            let name = p
                .path
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| "photo".to_string());
            match api.upload_bytes(&p.path) {
                Ok(tok) => {
                    println!("  uploaded bytes: {name}");
                    tokens.push((name, tok));
                }
                Err(e) => {
                    eprintln!("  FAILED to upload {name}: {e:#}");
                    failed += 1;
                }
            }
        }

        // Register the uploaded bytes as media items inside the album, 50 at a time.
        for chunk in tokens.chunks(50) {
            match api.batch_create(&album_id, chunk) {
                Ok(ok) => uploaded += ok,
                Err(e) => {
                    eprintln!("  FAILED to add a batch to the album: {e:#}");
                    failed += chunk.len();
                }
            }
        }
    }

    println!("\nDone. {uploaded} added, {failed} failed.");
    if failed > 0 {
        std::process::exit(1);
    }
    Ok(())
}
