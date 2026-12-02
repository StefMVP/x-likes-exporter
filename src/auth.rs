use crate::model::{Result, atomic_write_private};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use jiff::Timestamp;
use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs,
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    path::Path,
    time::{Duration, Instant},
};

pub const DEFAULT_SCOPES: &[&str] = &[
    "users.read",
    "tweet.read",
    "like.read",
    "bookmark.read",
    "offline.access",
];
pub const DEFAULT_AUTH_URL: &str = "https://x.com/i/oauth2/authorize";
pub const DEFAULT_TOKEN_URL: &str = "https://api.x.com/2/oauth2/token";
pub const DEFAULT_API_BASE: &str = "https://api.x.com";

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthRecord {
    pub client_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_secret: Option<String>,
    pub user_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    pub access_token: String,
    pub refresh_token: String,
    pub expires_at: i64,
    #[serde(default)]
    pub scopes: Vec<String>,
}

impl AuthRecord {
    pub fn has_scope(&self, scope: &str) -> bool {
        self.scopes.iter().any(|s| s == scope)
    }

    pub fn is_expiring(&self, now_ms: i64) -> bool {
        self.expires_at < now_ms + 60_000
    }
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    refresh_token: Option<String>,
    expires_in: i64,
    scope: Option<String>,
}

#[derive(Deserialize)]
struct MeResponse {
    data: MeUser,
}

#[derive(Deserialize)]
struct MeUser {
    id: String,
    username: Option<String>,
}

pub fn load_auth(path: &Path) -> Result<AuthRecord> {
    let raw = fs::read_to_string(path).map_err(|err| {
        format!(
            "could not read OAuth file {} ({err}); run `twitter-extractor auth` first",
            path.display()
        )
    })?;
    Ok(serde_json::from_str(&raw)?)
}

pub fn save_auth(path: &Path, record: &AuthRecord) -> Result<()> {
    let mut data = serde_json::to_vec_pretty(record)?;
    data.push(b'\n');
    let _ = atomic_write_private(path, &data)?;
    Ok(())
}

fn random_b64url(num_bytes: usize) -> Result<String> {
    let mut bytes = vec![0u8; num_bytes];
    getrandom::fill(&mut bytes).map_err(|err| format!("random generation failed: {err}"))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

fn pkce_challenge(verifier: &str) -> String {
    let digest = Sha256::digest(verifier.as_bytes());
    URL_SAFE_NO_PAD.encode(digest)
}

fn url_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn parse_query_params(target: &str) -> Vec<(String, String)> {
    let Some((_, query)) = target.split_once('?') else {
        return Vec::new();
    };
    query
        .split('&')
        .filter_map(|pair| {
            let (k, v) = pair.split_once('=')?;
            Some((k.to_owned(), url_decode(v)))
        })
        .collect()
}

fn url_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3])
            && let Ok(val) = u8::from_str_radix(hex, 16)
        {
            out.push(val);
            i += 3;
            continue;
        }
        if bytes[i] == b'+' {
            out.push(b' ');
        } else {
            out.push(bytes[i]);
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn send_http_text(stream: &mut std::net::TcpStream, status: &str, body: &str) {
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}

pub fn refresh_token_if_needed(
    client: &Client,
    auth_file: &Path,
    token_url: &str,
) -> Result<AuthRecord> {
    let mut auth = load_auth(auth_file)?;
    let now_ms = Timestamp::now().as_millisecond();
    if !auth.is_expiring(now_ms) {
        return Ok(auth);
    }

    match exchange_refresh_token(client, &auth, token_url) {
        Ok(updated) => {
            save_auth(auth_file, &updated)?;
            Ok(updated)
        }
        Err(first_err) => {
            // Another process sharing this auth file may have already rotated the refresh token.
            let latest = load_auth(auth_file)?;
            if latest.refresh_token == auth.refresh_token {
                return Err(format!(
                    "X token refresh failed ({first_err}). Stored credentials were preserved; reconnect with `twitter-extractor auth`."
                )
                .into());
            }
            auth = latest;
            if !auth.is_expiring(Timestamp::now().as_millisecond()) {
                return Ok(auth);
            }
            let updated = exchange_refresh_token(client, &auth, token_url)?;
            save_auth(auth_file, &updated)?;
            Ok(updated)
        }
    }
}

fn exchange_refresh_token(
    client: &Client,
    auth: &AuthRecord,
    token_url: &str,
) -> Result<AuthRecord> {
    let mut request = client.post(token_url).form(&[
        ("grant_type", "refresh_token"),
        ("refresh_token", auth.refresh_token.as_str()),
        ("client_id", auth.client_id.as_str()),
    ]);
    if let Some(secret) = auth.client_secret.as_deref().filter(|s| !s.is_empty()) {
        request = request.basic_auth(&auth.client_id, Some(secret));
    }
    let response = request.send()?;
    let status = response.status();
    if !status.is_success() {
        let body = response.text().unwrap_or_default();
        return Err(format!("HTTP {status}: {body}").into());
    }
    let tokens: TokenResponse = response.json()?;
    let refresh_token = tokens
        .refresh_token
        .filter(|s| !s.is_empty())
        .ok_or("X refresh response omitted refresh_token")?;
    let scopes = tokens
        .scope
        .map(|s| s.split_whitespace().map(str::to_owned).collect())
        .unwrap_or_else(|| auth.scopes.clone());
    Ok(AuthRecord {
        client_id: auth.client_id.clone(),
        client_secret: auth.client_secret.clone(),
        user_id: auth.user_id.clone(),
        username: auth.username.clone(),
        access_token: tokens.access_token,
        refresh_token,
        expires_at: Timestamp::now().as_millisecond() + tokens.expires_in * 1000,
        scopes,
    })
}

pub fn run_oauth_authorize(
    auth_file: &Path,
    client_id: Option<String>,
    client_secret: Option<String>,
    port: u16,
    scopes: &[String],
) -> Result<AuthRecord> {
    let existing = load_auth(auth_file).ok();
    let client_id = client_id
        .or_else(|| existing.as_ref().map(|a| a.client_id.clone()))
        .ok_or("pass --client-id or set X_CLIENT_ID (or have an existing auth file)")?;
    let client_secret =
        client_secret.or_else(|| existing.as_ref().and_then(|a| a.client_secret.clone()));

    let redirect_uri = format!("http://127.0.0.1:{port}/callback");
    let verifier = random_b64url(32)?;
    let challenge = pkce_challenge(&verifier);
    let state = random_b64url(24)?;
    let scope_str = if scopes.is_empty() {
        DEFAULT_SCOPES.join(" ")
    } else {
        scopes.join(" ")
    };

    let auth_url = format!(
        "{DEFAULT_AUTH_URL}?response_type=code&client_id={}&redirect_uri={}&scope={}&state={}&code_challenge={}&code_challenge_method=S256",
        url_encode(&client_id),
        url_encode(&redirect_uri),
        url_encode(&scope_str),
        url_encode(&state),
        url_encode(&challenge),
    );

    let listener = bind_callback_listener(port)?;
    listener.set_nonblocking(true)?;
    eprintln!("Open this URL in a browser on this computer:\n\n{auth_url}\n");
    eprintln!("Waiting up to 5 minutes for callback on {redirect_uri}...");

    let deadline = Instant::now() + Duration::from_secs(300);
    let code = loop {
        if Instant::now() >= deadline {
            return Err("X authorization timed out after 5 minutes".into());
        }
        match listener.accept() {
            Ok((mut stream, _)) => {
                stream.set_read_timeout(Some(Duration::from_secs(10)))?;
                let mut reader = BufReader::new(stream.try_clone()?);
                let mut request_line = String::new();
                reader.read_line(&mut request_line)?;
                let target = request_line.split_whitespace().nth(1).unwrap_or("/");
                if !target.starts_with("/callback") {
                    send_http_text(&mut stream, "404 Not Found", "Not found");
                    continue;
                }
                let params = parse_query_params(target);
                let got_state = params
                    .iter()
                    .find(|(k, _)| k == "state")
                    .map(|(_, v)| v.as_str());
                let got_code = params
                    .iter()
                    .find(|(k, _)| k == "code")
                    .map(|(_, v)| v.clone());
                if got_state != Some(state.as_str()) || got_code.is_none() {
                    send_http_text(
                        &mut stream,
                        "400 Bad Request",
                        "Authorization was denied or state did not match.",
                    );
                    continue;
                }
                send_http_text(
                    &mut stream,
                    "200 OK",
                    "Your X account is connected. Return to the terminal.",
                );
                break got_code.unwrap();
            }
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(err) => return Err(err.into()),
        }
    };

    let client = Client::builder().timeout(Duration::from_secs(30)).build()?;
    let mut token_req = client.post(DEFAULT_TOKEN_URL).form(&[
        ("grant_type", "authorization_code"),
        ("code", code.as_str()),
        ("redirect_uri", redirect_uri.as_str()),
        ("code_verifier", verifier.as_str()),
        ("client_id", client_id.as_str()),
    ]);
    if let Some(secret) = client_secret.as_deref().filter(|s| !s.is_empty()) {
        token_req = token_req.basic_auth(&client_id, Some(secret));
    }
    let token_resp = token_req.send()?;
    if !token_resp.status().is_success() {
        let status = token_resp.status();
        let body = token_resp.text().unwrap_or_default();
        return Err(format!("token exchange failed (HTTP {status}): {body}").into());
    }
    let tokens: TokenResponse = token_resp.json()?;
    let refresh_token = tokens
        .refresh_token
        .filter(|s| !s.is_empty())
        .ok_or("X did not return a refresh_token; ensure offline.access scope is enabled")?;

    let me_resp = client
        .get(format!("{DEFAULT_API_BASE}/2/users/me"))
        .bearer_auth(&tokens.access_token)
        .send()?;
    if !me_resp.status().is_success() {
        let status = me_resp.status();
        let body = me_resp.text().unwrap_or_default();
        return Err(format!("GET /2/users/me failed (HTTP {status}): {body}").into());
    }
    let me: MeResponse = me_resp.json()?;
    let granted: Vec<String> = tokens
        .scope
        .map(|s| s.split_whitespace().map(str::to_owned).collect())
        .unwrap_or_default();
    let granted_set: BTreeSet<&str> = granted.iter().map(String::as_str).collect();
    if !granted_set.contains("users.read") || !granted_set.contains("tweet.read") {
        return Err(format!("missing required base scopes in {:?}", granted).into());
    }

    let record = AuthRecord {
        client_id,
        client_secret,
        user_id: me.data.id,
        username: me.data.username,
        access_token: tokens.access_token,
        refresh_token,
        expires_at: Timestamp::now().as_millisecond() + tokens.expires_in * 1000,
        scopes: granted,
    };
    save_auth(auth_file, &record)?;
    Ok(record)
}

fn bind_callback_listener(port: u16) -> Result<TcpListener> {
    TcpListener::bind(("127.0.0.1", port)).map_err(|err| {
        if err.kind() == std::io::ErrorKind::AddrInUse {
            format!(
                "cannot bind OAuth callback listener on 127.0.0.1:{port}: address already in use. \
                 Find what holds it with `ss -tlnp 'sport = :{port}'`, stop it, or pass `--port <PORT>` \
                 if that callback URI is registered on your X app."
            )
            .into()
        } else {
            format!("cannot bind OAuth callback listener on 127.0.0.1:{port}: {err}").into()
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bind_callback_listener_reports_actionable_port_conflict() {
        let held = TcpListener::bind(("127.0.0.1", 0)).expect("bind ephemeral port");
        let port = held.local_addr().expect("local addr").port();

        let err = bind_callback_listener(port)
            .expect_err("occupied port should fail")
            .to_string();
        assert!(err.contains(&format!("127.0.0.1:{port}")), "got: {err}");
        assert!(
            err.contains(&format!("ss -tlnp 'sport = :{port}'")),
            "got: {err}"
        );
        assert!(err.contains("--port"), "got: {err}");
    }
}
