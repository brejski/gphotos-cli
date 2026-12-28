use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

const AUTH_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
// Append-only scope: lets this app create albums and add media it uploads.
const SCOPE: &str = "https://www.googleapis.com/auth/photoslibrary.appendonly";

/// OAuth client id/secret for your own Google Cloud project.
struct Credentials {
    client_id: String,
    client_secret: String,
}

/// Cached OAuth token, persisted to disk.
#[derive(Serialize, Deserialize)]
struct Token {
    access_token: String,
    refresh_token: String,
    /// Unix seconds when `access_token` stops being valid.
    expires_at: i64,
}

/// A ready-to-use, auto-refreshing authenticated client.
pub struct Session {
    client: reqwest::blocking::Client,
    creds: Credentials,
    token: Token,
}

pub fn config_dir() -> Result<PathBuf> {
    let base = dirs::config_dir().ok_or_else(|| anyhow!("cannot find a config directory"))?;
    Ok(base.join("gphotos-cli"))
}

fn token_path() -> Result<PathBuf> {
    Ok(config_dir()?.join("token.json"))
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Load OAuth client credentials from env vars or a Google client-secret file.
///
/// Looked up in order:
///   1. $GPHOTOS_CLIENT_ID + $GPHOTOS_CLIENT_SECRET
///   2. file at $GPHOTOS_CREDENTIALS
///   3. <config dir>/credentials.json
///   4. ./credentials.json
fn load_credentials() -> Result<Credentials> {
    if let (Ok(id), Ok(secret)) = (
        std::env::var("GPHOTOS_CLIENT_ID"),
        std::env::var("GPHOTOS_CLIENT_SECRET"),
    ) {
        if !id.is_empty() && !secret.is_empty() {
            return Ok(Credentials {
                client_id: id,
                client_secret: secret,
            });
        }
    }

    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(p) = std::env::var("GPHOTOS_CREDENTIALS") {
        candidates.push(PathBuf::from(p));
    }
    candidates.push(config_dir()?.join("credentials.json"));
    candidates.push(PathBuf::from("credentials.json"));

    for path in candidates {
        if path.is_file() {
            return parse_credentials_file(&path)
                .with_context(|| format!("reading credentials from {}", path.display()));
        }
    }

    bail!(
        "no OAuth credentials found.\n\
         Set GPHOTOS_CLIENT_ID and GPHOTOS_CLIENT_SECRET, or place a Google OAuth \
         client-secret file at {}/credentials.json (see README).",
        config_dir()?.display()
    )
}

/// Accepts either Google's downloaded `{\"installed\":{...}}` file or a flat
/// `{\"client_id\":..,\"client_secret\":..}` file.
fn parse_credentials_file(path: &PathBuf) -> Result<Credentials> {
    let text = fs::read_to_string(path)?;
    let json: serde_json::Value = serde_json::from_str(&text)?;
    let obj = json
        .get("installed")
        .or_else(|| json.get("web"))
        .unwrap_or(&json);
    let client_id = obj
        .get("client_id")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow!("client_id missing"))?
        .to_string();
    let client_secret = obj
        .get("client_secret")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow!("client_secret missing"))?
        .to_string();
    Ok(Credentials {
        client_id,
        client_secret,
    })
}

/// Response shape from Google's token endpoint.
#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    expires_in: i64,
}

/// Run the interactive browser login and cache the resulting token.
pub fn login() -> Result<()> {
    let creds = load_credentials()?;
    let client = reqwest::blocking::Client::new();

    // Loopback redirect on an ephemeral port (allowed for "Desktop app" clients).
    let listener = TcpListener::bind("127.0.0.1:0").context("binding loopback port")?;
    let port = listener.local_addr()?.port();
    let redirect_uri = format!("http://127.0.0.1:{port}");
    let state = nonce();

    let auth_url = format!(
        "{AUTH_URL}?response_type=code&client_id={}&redirect_uri={}&scope={}&state={}&access_type=offline&prompt=consent",
        urlencode(&creds.client_id),
        urlencode(&redirect_uri),
        urlencode(SCOPE),
        urlencode(&state),
    );

    println!("Opening your browser to authorize gphotos-cli...");
    println!("If it does not open, visit this URL:\n\n{auth_url}\n");
    open_browser(&auth_url);

    let (code, got_state) = wait_for_code(&listener)?;
    if got_state != state {
        bail!("state mismatch — possible CSRF, aborting");
    }

    // Exchange the authorization code for tokens.
    let resp = client
        .post(TOKEN_URL)
        .form(&[
            ("code", code.as_str()),
            ("client_id", creds.client_id.as_str()),
            ("client_secret", creds.client_secret.as_str()),
            ("redirect_uri", redirect_uri.as_str()),
            ("grant_type", "authorization_code"),
        ])
        .send()?;

    if !resp.status().is_success() {
        bail!("token exchange failed: {}", resp.text().unwrap_or_default());
    }
    let tr: TokenResponse = resp.json()?;
    let refresh = tr
        .refresh_token
        .ok_or_else(|| anyhow!("Google did not return a refresh token; try revoking access and logging in again"))?;

    let token = Token {
        access_token: tr.access_token,
        refresh_token: refresh,
        expires_at: now() + tr.expires_in - 60,
    };
    save_token(&token)?;
    Ok(())
}

pub fn logout() -> Result<()> {
    let p = token_path()?;
    if p.exists() {
        fs::remove_file(&p)?;
    }
    let albums = config_dir()?.join("albums.json");
    if albums.exists() {
        fs::remove_file(&albums)?;
    }
    let _ = crate::ledger::clear();
    Ok(())
}

fn save_token(token: &Token) -> Result<()> {
    let dir = config_dir()?;
    fs::create_dir_all(&dir)?;
    let path = token_path()?;
    fs::write(&path, serde_json::to_vec_pretty(token)?)?;
    // Best effort: tighten permissions on Unix.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

fn load_token() -> Result<Token> {
    let path = token_path()?;
    let text = fs::read_to_string(&path)
        .with_context(|| format!("reading {}", path.display()))?;
    Ok(serde_json::from_str(&text)?)
}

impl Session {
    /// Load the cached token and prepare an authenticated client.
    pub fn load() -> Result<Self> {
        let creds = load_credentials()?;
        let token = load_token()?;
        Ok(Session {
            client: reqwest::blocking::Client::new(),
            creds,
            token,
        })
    }

    pub fn http(&self) -> &reqwest::blocking::Client {
        &self.client
    }

    /// Return a valid access token, refreshing and re-persisting if expired.
    pub fn access_token(&mut self) -> Result<String> {
        if now() >= self.token.expires_at {
            self.refresh()?;
        }
        Ok(self.token.access_token.clone())
    }

    fn refresh(&mut self) -> Result<()> {
        let resp = self
            .client
            .post(TOKEN_URL)
            .form(&[
                ("client_id", self.creds.client_id.as_str()),
                ("client_secret", self.creds.client_secret.as_str()),
                ("refresh_token", self.token.refresh_token.as_str()),
                ("grant_type", "refresh_token"),
            ])
            .send()?;
        if !resp.status().is_success() {
            bail!(
                "token refresh failed ({}): {} — try `gphotos-cli login` again",
                resp.status(),
                resp.text().unwrap_or_default()
            );
        }
        let tr: TokenResponse = resp.json()?;
        self.token.access_token = tr.access_token;
        self.token.expires_at = now() + tr.expires_in - 60;
        if let Some(r) = tr.refresh_token {
            self.token.refresh_token = r;
        }
        save_token(&self.token)?;
        Ok(())
    }
}

/// Block until the browser hits our loopback server, returning (code, state).
fn wait_for_code(listener: &TcpListener) -> Result<(String, String)> {
    for stream in listener.incoming() {
        let mut stream = stream?;
        let mut reader = BufReader::new(&stream);
        let mut request_line = String::new();
        reader.read_line(&mut request_line)?;

        // request_line looks like: GET /?code=...&state=... HTTP/1.1
        let path = request_line.split_whitespace().nth(1).unwrap_or("");
        let query = path.splitn(2, '?').nth(1).unwrap_or("");
        let params = parse_query(query);

        let body = if params.contains_key("code") {
            "<html><body><h2>gphotos-cli: you're authorized.</h2>\
             <p>You can close this tab and return to the terminal.</p></body></html>"
        } else {
            "<html><body><h2>gphotos-cli: authorization failed.</h2></body></html>"
        };
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        let _ = stream.write_all(response.as_bytes());
        let _ = stream.flush();

        if let Some(err) = params.get("error") {
            bail!("authorization denied: {err}");
        }
        if let Some(code) = params.get("code") {
            let state = params.get("state").cloned().unwrap_or_default();
            return Ok((code.clone(), state));
        }
        // Ignore stray requests (e.g. favicon) and keep listening.
    }
    bail!("browser never returned an authorization code")
}

fn parse_query(query: &str) -> std::collections::HashMap<String, String> {
    let mut map = std::collections::HashMap::new();
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let mut it = pair.splitn(2, '=');
        let k = it.next().unwrap_or("");
        let v = it.next().unwrap_or("");
        map.insert(urldecode(k), urldecode(v));
    }
    map
}

/// Minimal percent-encoder for query values.
fn urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn urldecode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hi = hex_val(bytes[i + 1]);
                let lo = hex_val(bytes[i + 2]);
                if let (Some(hi), Some(lo)) = (hi, lo) {
                    out.push(hi * 16 + lo);
                    i += 3;
                    continue;
                }
                out.push(bytes[i]);
                i += 1;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// A random-ish CSRF nonce without pulling in an RNG crate.
fn nonce() -> String {
    let t = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id() as u128;
    format!("{:x}{:x}", t, pid.wrapping_mul(0x9E3779B97F4A7C15))
}

fn open_browser(url: &str) {
    let candidates: &[(&str, &[&str])] = &[
        ("xdg-open", &[]),
        ("wslview", &[]),
        ("open", &[]),
        ("sensible-browser", &[]),
    ];
    for (cmd, args) in candidates {
        let mut c = std::process::Command::new(cmd);
        c.args(*args).arg(url);
        if c
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .is_ok()
        {
            return;
        }
    }
    // Fall through silently — the URL was already printed.
}
