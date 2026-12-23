//! Spotify authentication for iOS:
//! 1. Local Spotify Connect (Zeroconf) HTTP pairing server — paired with iOS native Bonjour
//!    (`NetService` publishing `_spotify-connect._tcp`), so no multicast entitlement is needed!
//! 2. Direct OAuth2 PKCE loopback flow (`127.0.0.1:8898/login`) for one-tap Safari login.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use aes::cipher::{BlockDecrypt, KeyInit, KeyIvInit, StreamCipher};
use anyhow::{anyhow, bail, Context, Result};
use base64::engine::general_purpose::{STANDARD as BASE64, URL_SAFE_NO_PAD};
use base64::Engine;
use hmac::{Hmac, Mac};
use librespot_core::authentication::Credentials;
use librespot_core::diffie_hellman::DhLocalKeys;
use librespot_protocol::authentication::AuthenticationType;
use protobuf::Enum;
use rand::RngCore;
use sha1::{Digest as _, Sha1};
use sha2::Sha256;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, watch};

type HmacSha1 = Hmac<Sha1>;
type Aes128Ctr = ctr::Ctr128BE<aes::Aes128>;

/// Spotify's official desktop client identity used by librespot for playback auth.
pub const PLAYBACK_CLIENT_ID: &str = "65b708073fc0480ea92a077233ca87bd";
pub const PLAYBACK_REDIRECT_PORT: u16 = 8898;
pub const PLAYBACK_REDIRECT_URI: &str = "http://127.0.0.1:8898/login";
const AUTHORIZE_URL: &str = "https://accounts.spotify.com/authorize";
const TOKEN_URL: &str = "https://accounts.spotify.com/api/token";

pub struct PairingServerHandle {
    pub port: u16,
    cancel_tx: watch::Sender<bool>,
}

impl PairingServerHandle {
    pub fn stop(&self) {
        let _ = self.cancel_tx.send(true);
    }
}

/// Starts a local HTTP server implementing Spotify's Zeroconf pairing endpoints
/// (`getInfo`, `addUser`, `resetUsers`). Swift advertises `handle.port` over iOS Bonjour.
/// Once the official Spotify app selects this device, decrypted `Credentials` are sent on `cred_tx`.
pub async fn start_zeroconf_pairing_server(
    device_id: String,
    device_name: String,
    cred_tx: mpsc::UnboundedSender<Credentials>,
) -> Result<PairingServerHandle> {
    let listener = TcpListener::bind(("0.0.0.0", 0))
        .await
        .context("failed to bind local pairing HTTP port")?;
    let port = listener.local_addr()?.port();
    let (cancel_tx, mut cancel_rx) = watch::channel(false);

    let keys = Arc::new(DhLocalKeys::random(&mut rand::rng()));
    let public_key_b64 = BASE64.encode(keys.public_key());

    tokio::spawn(async move {
        loop {
            let accepted = tokio::select! {
                res = listener.accept() => res,
                _ = cancel_rx.changed() => {
                    if *cancel_rx.borrow() {
                        break;
                    }
                    continue;
                }
            };
            let Ok((stream, _peer)) = accepted else {
                continue;
            };

            let keys = Arc::clone(&keys);
            let public_key_b64 = public_key_b64.clone();
            let device_id = device_id.clone();
            let device_name = device_name.clone();
            let cred_tx = cred_tx.clone();

            tokio::spawn(async move {
                let _ = handle_zeroconf_connection(
                    stream,
                    &keys,
                    &public_key_b64,
                    &device_id,
                    &device_name,
                    &cred_tx,
                )
                .await;
            });
        }
    });

    Ok(PairingServerHandle { port, cancel_tx })
}

async fn handle_zeroconf_connection(
    mut stream: tokio::net::TcpStream,
    keys: &DhLocalKeys,
    public_key_b64: &str,
    device_id: &str,
    device_name: &str,
    cred_tx: &mpsc::UnboundedSender<Credentials>,
) -> Result<()> {
    let mut reader = BufReader::new(&mut stream);
    let mut request_line = String::new();
    tokio::time::timeout(Duration::from_secs(5), reader.read_line(&mut request_line)).await??;
    let parts: Vec<&str> = request_line.split_whitespace().collect();
    if parts.len() < 2 {
        return Ok(());
    }
    let method = parts[0];
    let target = parts[1];

    let mut content_length: usize = 0;
    loop {
        let mut header = String::new();
        let n = tokio::time::timeout(Duration::from_secs(5), reader.read_line(&mut header)).await??;
        if n == 0 || header == "\r\n" || header == "\n" {
            break;
        }
        if let Some((k, v)) = header.split_once(':') {
            if k.trim().eq_ignore_ascii_case("content-length") {
                content_length = v.trim().parse().unwrap_or(0).min(64 * 1024);
            }
        }
    }

    let mut body_bytes = vec![0u8; content_length];
    if content_length > 0 {
        tokio::time::timeout(Duration::from_secs(5), reader.read_exact(&mut body_bytes)).await??;
    }

    let query_str = target.split_once('?').map(|(_, q)| q).unwrap_or("");
    let mut params = parse_form_params(query_str);
    if method.eq_ignore_ascii_case("POST") && !body_bytes.is_empty() {
        let body_str = String::from_utf8_lossy(&body_bytes);
        for (k, v) in parse_form_params(&body_str) {
            params.insert(k, v);
        }
    }

    let action = params.get("action").map(String::as_str).unwrap_or("getInfo");

    let json_reply = match action {
        "getInfo" => serde_json::json!({
            "status": 101,
            "statusString": "ERROR-OK",
            "spotifyError": 0,
            "version": "2.9.0",
            "deviceID": device_id,
            "deviceType": "SMARTPHONE",
            "remoteName": device_name,
            "activeUser": "",
            "brandDisplayName": "SpotiOS",
            "modelDisplayName": "SpotiOS",
            "publicKey": public_key_b64,
            "tokenType": "default",
            "clientID": PLAYBACK_CLIENT_ID,
            "scope": "streaming",
            "availability": "",
            "supported_drm_media_formats": [],
            "aliases": [],
            "libraryVersion": "0.8.0",
            "resolverVersion": "1",
            "groupStatus": "NONE",
            "voiceSupport": "NO",
            "productID": 0
        })
        .to_string(),
        "addUser" => {
            let username = params.get("userName").cloned().unwrap_or_default();
            let blob_b64 = params.get("blob").cloned().unwrap_or_default();
            let client_key_b64 = params.get("clientKey").cloned().unwrap_or_default();
            match decrypt_zeroconf_credentials(keys, device_id, &username, &blob_b64, &client_key_b64) {
                Ok(creds) => {
                    let _ = cred_tx.send(creds);
                    serde_json::json!({
                        "status": 101,
                        "statusString": "ERROR-OK",
                        "spotifyError": 0
                    })
                    .to_string()
                }
                Err(err) => {
                    log::warn!("Zeroconf addUser decryption failed: {err}");
                    serde_json::json!({
                        "status": 202,
                        "statusString": "ERROR-INVALID-ARGUMENTS",
                        "spotifyError": 0
                    })
                    .to_string()
                }
            }
        }
        "resetUsers" => serde_json::json!({
            "status": 101,
            "statusString": "ERROR-OK",
            "spotifyError": 0
        })
        .to_string(),
        _ => serde_json::json!({
            "status": 202,
            "statusString": "ERROR-INVALID-ARGUMENTS",
            "spotifyError": 0
        })
        .to_string(),
    };

    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}",
        json_reply.len(),
        json_reply
    );
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.shutdown().await;
    Ok(())
}

fn parse_form_params(input: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for pair in input.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        let k_dec = urlencoding::decode(&k.replace('+', " "))
            .map(|c| c.into_owned())
            .unwrap_or_else(|_| k.to_string());
        let v_dec = urlencoding::decode(&v.replace('+', " "))
            .map(|c| c.into_owned())
            .unwrap_or_else(|_| v.to_string());
        map.insert(k_dec, v_dec);
    }
    map
}

/// Decrypts the Spotify Connect Zeroconf `addUser` blob into reusable `librespot` `Credentials`.
pub fn decrypt_zeroconf_credentials(
    local_keys: &DhLocalKeys,
    device_id: &str,
    username: &str,
    blob_b64: &str,
    client_key_b64: &str,
) -> Result<Credentials> {
    let signed = BASE64
        .decode(blob_b64.trim())
        .context("invalid base64 blob")?;
    if signed.len() < 16 + 20 + 1 {
        bail!("blob too short");
    }
    let iv = &signed[..16];
    let checksum = &signed[signed.len() - 20..];
    let mut encrypted = signed[16..signed.len() - 20].to_vec();

    let remote_key = BASE64
        .decode(client_key_b64.trim())
        .context("invalid base64 clientKey")?;
    let shared_secret = local_keys.shared_secret(&remote_key);
    let base_key = &Sha1::digest(&shared_secret)[..16];

    let checksum_key = {
        let mut mac = <HmacSha1 as Mac>::new_from_slice(base_key).expect("hmac key");
        mac.update(b"checksum");
        mac.finalize().into_bytes()
    };
    let expected_mac = {
        let mut mac = <HmacSha1 as Mac>::new_from_slice(&checksum_key).expect("hmac key");
        mac.update(&encrypted);
        mac.finalize().into_bytes()
    };
    if expected_mac.as_slice() != checksum {
        bail!("zeroconf HMAC checksum mismatch");
    }

    let encryption_key = {
        let mut mac = <HmacSha1 as Mac>::new_from_slice(base_key).expect("hmac key");
        mac.update(b"encryption");
        mac.finalize().into_bytes()
    };
    let mut cipher = Aes128Ctr::new_from_slices(&encryption_key[..16], iv)
        .map_err(|_| anyhow!("failed to initialize AES-128-CTR"))?;
    cipher.apply_keystream(&mut encrypted);

    let inner_b64 = String::from_utf8(encrypted).context("decrypted blob is not UTF-8 base64")?;
    let mut inner = BASE64
        .decode(inner_b64.trim())
        .context("inner blob base64 decode failed")?;
    if inner.is_empty() || inner.len() % 16 != 0 {
        bail!("inner blob length not aligned to AES block size");
    }

    let secret = Sha1::digest(device_id.as_bytes());
    let mut derived = [0u8; 20];
    pbkdf2::pbkdf2_hmac::<Sha1>(&secret, username.as_bytes(), 0x100, &mut derived);
    let mut blob_key = Sha1::digest(derived).to_vec();
    blob_key.extend_from_slice(&[0, 0, 0, 20]);

    let aes_ecb = aes::Aes192::new_from_slice(&blob_key)
        .map_err(|_| anyhow!("failed to initialize AES-192-ECB"))?;
    for block in inner.chunks_exact_mut(16) {
        aes_ecb.decrypt_block(block.into());
    }

    // Reverse Spotify's XOR obfuscation pass
    let len = inner.len();
    for i in 0..len.saturating_sub(0x10) {
        inner[len - 1 - i] ^= inner[len - 1 - i - 0x10];
    }

    parse_inner_blob(&inner, username)
}

fn read_varint(bytes: &[u8], cursor: &mut usize) -> Result<u32> {
    let mut result: u32 = 0;
    let mut shift: u32 = 0;
    for _ in 0..5 {
        let b = *bytes.get(*cursor).ok_or_else(|| anyhow!("unexpected EOF"))?;
        *cursor += 1;
        result |= ((b & 0x7f) as u32) << shift;
        if b < 0x80 {
            return Ok(result);
        }
        shift += 7;
    }
    bail!("varint too long")
}

fn read_bytes_field(bytes: &[u8], cursor: &mut usize) -> Result<Vec<u8>> {
    let len = read_varint(bytes, cursor)? as usize;
    let end = cursor.checked_add(len).ok_or_else(|| anyhow!("overflow"))?;
    let slice = bytes.get(*cursor..end).ok_or_else(|| anyhow!("truncated field"))?;
    *cursor = end;
    Ok(slice.to_vec())
}

fn parse_inner_blob(blob: &[u8], fallback_username: &str) -> Result<Credentials> {
    let mut cursor = 0usize;
    let mut username = fallback_username.to_string();
    let mut auth_type_i32: i32 = 1; // AUTHENTICATION_STORED_SPOTIFY_CREDENTIALS
    let mut auth_data: Vec<u8> = Vec::new();

    // Parse Spotify inner blob fields:
    // Optional leading unknown field (e.g. tag 0x01 + varint len + bytes),
    // 0x49 = username bytes, 0x50 = auth_type varint, 0x51 = auth_data bytes
    while cursor < blob.len() {
        let tag = blob[cursor];
        cursor += 1;
        match tag {
            0x01 => {
                // Leading field present in some official Spotify clients
                let _ = read_bytes_field(blob, &mut cursor)?;
            }
            0x49 => {
                let raw = read_bytes_field(blob, &mut cursor)?;
                if let Ok(s) = String::from_utf8(raw) {
                    if !s.is_empty() {
                        username = s;
                    }
                }
            }
            0x50 => {
                auth_type_i32 = read_varint(blob, &mut cursor)? as i32;
            }
            0x51 => {
                auth_data = read_bytes_field(blob, &mut cursor)?;
                break;
            }
            _ => {
                if !auth_data.is_empty() {
                    break;
                }
            }
        }
    }

    if auth_data.is_empty() {
        bail!("no auth_data found in decrypted Zeroconf blob");
    }

    Ok(Credentials {
        username: Some(username),
        auth_type: AuthenticationType::from_i32(auth_type_i32)
            .unwrap_or(AuthenticationType::AUTHENTICATION_STORED_SPOTIFY_CREDENTIALS),
        auth_data,
    })
}

/// Interactive OAuth2 PKCE flow using Spotify's playback client ID + localhost loopback listener.
pub struct OAuthStart {
    pub auth_url: String,
    pub verifier: String,
    pub state: String,
    pub listener: TcpListener,
}

fn random_token(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    rand::rng().fill_bytes(&mut buf);
    URL_SAFE_NO_PAD.encode(buf)
}

pub fn begin_playback_oauth() -> Result<OAuthStart> {
    let addr: SocketAddr = ([127, 0, 0, 1], PLAYBACK_REDIRECT_PORT).into();
    let std_listener = std::net::TcpListener::bind(addr)
        .with_context(|| format!("port {PLAYBACK_REDIRECT_PORT} already in use"))?;
    std_listener.set_nonblocking(true)?;
    let listener = TcpListener::from_std(std_listener)?;

    let verifier = random_token(48);
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let state = random_token(18);
    let auth_url = format!(
        "{AUTHORIZE_URL}?client_id={PLAYBACK_CLIENT_ID}&response_type=code&redirect_uri={}&code_challenge_method=S256&code_challenge={challenge}&state={state}&scope=streaming&show_dialog=true",
        urlencoding::encode(PLAYBACK_REDIRECT_URI),
    );

    Ok(OAuthStart {
        auth_url,
        verifier,
        state,
        listener,
    })
}

pub async fn complete_playback_oauth(
    start: OAuthStart,
    http: &reqwest::Client,
    mut cancel: watch::Receiver<bool>,
) -> Result<String> {
    let deadline = tokio::time::sleep(Duration::from_secs(5 * 60));
    tokio::pin!(deadline);

    let code = loop {
        let (mut stream, _) = tokio::select! {
            accepted = start.listener.accept() => accepted?,
            _ = cancel.changed() => {
                if *cancel.borrow() {
                    bail!("sign-in cancelled");
                }
                continue;
            }
            _ = &mut deadline => bail!("sign-in timed out"),
        };

        let mut reader = BufReader::new(&mut stream);
        let mut line = String::new();
        if tokio::time::timeout(Duration::from_secs(5), reader.read_line(&mut line))
            .await
            .is_err()
        {
            continue;
        }
        let target = line.split_whitespace().nth(1).unwrap_or("");
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        if path != "/login" {
            let _ = stream
                .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .await;
            continue;
        }
        let params = parse_form_params(query);
        let ok = params.get("state").map(String::as_str) == Some(start.state.as_str())
            && params.contains_key("code");
        let html = if ok {
            "<!doctype html><html><body style='background:#121212;color:#fff;font-family:-apple-system,sans-serif;text-align:center;padding:60px'><h2 style='color:#1DB954'>SpotiOS подключён!</h2><p>Закройте это окно и вернитесь в SpotiOS.</p></body></html>"
        } else {
            "<!doctype html><html><body style='background:#121212;color:#fff;font-family:-apple-system,sans-serif;text-align:center;padding:60px'><h2>Ошибка входа</h2><p>Вернитесь в SpotiOS и попробуйте снова.</p></body></html>"
        };
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            html.len(),
            html
        );
        let _ = stream.write_all(resp.as_bytes()).await;
        let _ = stream.shutdown().await;

        if ok {
            break params.get("code").cloned().unwrap();
        }
        if let Some(err) = params.get("error") {
            bail!("Spotify refused sign-in: {err}");
        }
    };

    #[derive(serde::Deserialize)]
    struct TokenResp {
        access_token: String,
    }

    let resp = http
        .post(TOKEN_URL)
        .form(&[
            ("client_id", PLAYBACK_CLIENT_ID),
            ("grant_type", "authorization_code"),
            ("code", code.as_str()),
            ("redirect_uri", PLAYBACK_REDIRECT_URI),
            ("code_verifier", start.verifier.as_str()),
        ])
        .send()
        .await
        .context("failed to exchange Spotify OAuth code")?;

    if !resp.status().is_success() {
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        bail!("Spotify token exchange failed ({status}): {text}");
    }

    let parsed: TokenResp = resp.json().await.context("invalid token JSON")?;
    Ok(parsed.access_token)
}
