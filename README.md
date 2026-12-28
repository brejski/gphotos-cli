# gphotos-cli

A tiny command-line tool to upload a folder of pictures to your Google Photos
account, automatically grouping them into albums by the time each photo was
taken.

```
gphotos-cli upload /path/to/folder
```

## Features

- Walks a folder (optionally recursively) for images and videos.
- Reads each photo's capture time from EXIF (`DateTimeOriginal`), falling back
  to the file's modification time.
- Groups photos into albums by **day** (default), **month**, or **year**.
- Creates the albums in your Google Photos library and adds the photos to them.
- Remembers album names it has created, so re-running reuses the same albums.

## Build

You need the Rust toolchain (`cargo`). If you don't have it, install it from
<https://rustup.rs>.

```bash
./build.sh
```

The binary is produced at `target/release/gphotos-cli`. Copy it somewhere on
your `PATH` if you like:

```bash
cp target/release/gphotos-cli ~/.local/bin/
```

## One-time Google setup

Google Photos requires you to use your **own** OAuth credentials.

1. Go to the [Google Cloud Console](https://console.cloud.google.com/) and
   create (or pick) a project.
2. Enable the **Photos Library API** for that project
   (APIs & Services → Library → "Photos Library API" → Enable).
3. Configure the **OAuth consent screen** (External is fine). While it is in
   "Testing" mode, add your own Google account under **Test users**.
4. Create an **OAuth client ID** of type **Desktop app**
   (APIs & Services → Credentials → Create credentials → OAuth client ID).
5. Download the client-secret JSON.

Then give the credentials to the tool in one of these ways:

- **Environment variables:**

  ```bash
  export GPHOTOS_CLIENT_ID="...apps.googleusercontent.com"
  export GPHOTOS_CLIENT_SECRET="..."
  ```

- **Or a file** named `credentials.json` placed at
  `~/.config/gphotos-cli/credentials.json` (the downloaded Google file works
  as-is), or pointed to by `$GPHOTOS_CREDENTIALS`.

## Usage

Log in once (opens a browser to authorize; the token is cached):

```bash
gphotos-cli login
```

Upload a folder, grouping by day:

```bash
gphotos-cli upload ~/Pictures/holiday
```

Other options:

```bash
# Group by month instead of day
gphotos-cli upload ~/Pictures/holiday --by month

# Include sub-folders
gphotos-cli upload ~/Pictures --recursive

# Prefix every album name, e.g. "Holiday 2024-06-15"
gphotos-cli upload ~/Pictures/holiday --album-prefix Holiday

# See what would happen without uploading (marks files already uploaded)
gphotos-cli upload ~/Pictures/holiday --dry-run

# Re-upload everything, ignoring the record of what was already uploaded
gphotos-cli upload ~/Pictures/holiday --no-resume

# Forget the cached token
gphotos-cli logout
```

## Resuming an interrupted upload

Every file that is successfully added to an album is recorded in
`~/.config/gphotos-cli/uploaded.json`, and that record is saved after each
batch of 50. If an upload is interrupted, just run the **same command again**:
files already uploaded are skipped (bytes and all), so it carries on from where
it stopped. Files are matched by path plus size and modification time, so an
edited or replaced file is uploaded again.

Use `--no-resume` to disregard that record and send every file again. Delete
`uploaded.json` (or run `logout`) to forget the history entirely.

Cached data lives in `~/.config/gphotos-cli/`:

- `token.json` — your OAuth access/refresh token (chmod `600`).
- `albums.json` — remembered album name → id mapping.
- `uploaded.json` — record of files already uploaded, used to resume.

## Notes and limitations

- The tool uses the `photoslibrary.appendonly` scope: it can create albums and
  add media it uploads, but it cannot read or modify your existing library.
  Because of that it can't list albums you already have, so it keeps its own
  local record of albums it created (`albums.json`). Delete that file if you
  want it to create fresh albums.
- Google may re-compress uploads unless they count against your storage quota;
  this behaviour is controlled by Google, not this tool.
- Uploads are done one file at a time, then registered into the album in
  batches of 50 (the API's limit).
