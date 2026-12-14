//! Subscription auth: RFC 8628 device login against auth.meta.com, and
//! minting ~24h Model API keys at POST https://api.meta.ai/muse-code/key.
//!
//! Files (never commit, never print contents):
//!   ~/.config/muse-api/identity.json  identity token (0600)
//!   ~/.config/model-api-key           minted key (0600)
//!   ~/.config/muse-api/key-meta.json  { minted_at, expires_at } (0600)

use serde_json::{json, Value};
use std::fs;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

pub const CLIENT_ID: &str = "1031625952748946"; // Muse CLI client id
const DEVICE_AUTH_URL: &str = "https://auth.meta.com/oidc/device/authorization/";
const DEVICE_TOKEN_URL: &str = "https://auth.meta.com/oidc/device/token/";
pub const MINT_URL: &str = "https://api.meta.ai/muse-code/key";
pub const KEY_LIFETIME_S: i64 = 24 * 3600;
const REFRESH_MARGIN_S: i64 = 3600;

pub struct Paths {
    pub identity: PathBuf,
    pub key: PathBuf,
    pub meta: PathBuf,
    pub pending: PathBuf,
}

pub fn paths() -> Paths {
    let home = std::env::var("HOME").unwrap_or_default();
    let state = PathBuf::from(&home).join(".config/muse-api");
    Paths {
        identity: state.join("identity.json"),
        key: PathBuf::from(&home).join(".config/model-api-key"),
        meta: state.join("key-meta.json"),
        pending: state.join("login-pending.json"),
    }
}

fn now_s() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn write_0600(path: &PathBuf, data: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("tmp");
    {
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)?;
        use std::io::Write;
        f.write_all(data)?;
    }
    fs::rename(&tmp, path)
}

fn save_json(path: &PathBuf, value: &Value) -> Result<(), String> {
    write_0600(path, serde_json::to_string(value).unwrap().as_bytes())
        .map_err(|e| e.to_string())
}

pub fn load_json(path: &PathBuf) -> Option<Value> {
    let text = fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

fn identity_token(paths: &Paths) -> Result<String, String> {
    let data = load_json(&paths.identity)
        .ok_or_else(|| "no identity token; run: muse-http-bridge login".to_string())?;
    data.get("identity_token")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .ok_or_else(|| "no identity token; run: muse-http-bridge login".to_string())
}

pub fn store_key(paths: &Paths, key: &str) -> Result<i64, String> {
    let expires = now_s() + KEY_LIFETIME_S;
    write_0600(&paths.key, format!("{key}\n").as_bytes()).map_err(|e| e.to_string())?;
    save_json(&paths.meta, &json!({"minted_at": now_s(), "expires_at": expires}))?;
    Ok(expires)
}

pub fn fresh_cached_key(paths: &Paths) -> Option<String> {
    let meta = load_json(&paths.meta)?;
    let exp = meta.get("expires_at")?.as_i64()?;
    if exp - now_s() < REFRESH_MARGIN_S {
        return None;
    }
    let key = fs::read_to_string(&paths.key).ok()?;
    let key = key.trim();
    if key.is_empty() {
        None
    } else {
        Some(key.to_string())
    }
}

pub fn key_expires_at(paths: &Paths) -> Option<i64> {
    load_json(&paths.meta)?.get("expires_at")?.as_i64()
}

pub async fn mint(client: &reqwest::Client, identity: &str) -> Result<String, String> {
    let resp = client
        .post(MINT_URL)
        .header("Authorization", format!("Bearer {identity}"))
        .header("x-api-version", "1.0.0")
        .header("Accept", "application/json")
        .json(&json!({}))
        .send()
        .await
        .map_err(|e| e.to_string())?;
    let status = resp.status();
    let data: Value = resp.json().await.unwrap_or(Value::Null);
    if status.as_u16() == 401 || status.as_u16() == 403 {
        return Err(
            "Meta session expired (identity token dead). Run: muse-http-bridge login"
                .to_string(),
        );
    }
    if !status.is_success() {
        return Err(format!("mint failed status={} detail={}", status, data));
    }
    data.get("api_key")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .ok_or_else(|| format!("mint returned no api_key: {data}"))
}

/// Cached key when fresh, otherwise mint a new one. `force` always mints.
pub async fn ensure_key(client: &reqwest::Client, force: bool) -> Result<String, String> {
    let p = paths();
    if !force {
        if let Some(key) = fresh_cached_key(&p) {
            return Ok(key);
        }
    }
    let token = identity_token(&p)?;
    let key = mint(client, &token).await?;
    store_key(&p, &key)?;
    Ok(key)
}

async fn post_form(
    client: &reqwest::Client,
    url: &str,
    form: &[(&str, &str)],
) -> Result<(u16, Value), String> {
    let resp = client
        .post(url)
        .form(form)
        .header("Accept", "application/json")
        .send()
        .await
        .map_err(|e| e.to_string())?;
    let status = resp.status().as_u16();
    let data: Value = resp.json().await.unwrap_or(Value::Null);
    Ok((status, data))
}

/// One-time device login; prints the approval URL and code, then polls.
pub async fn login(client: &reqwest::Client) -> Result<(), String> {
    let p = paths();
    let (status, data) = post_form(client, DEVICE_AUTH_URL, &[("client_id", CLIENT_ID)]).await?;
    if status != 200 {
        return Err(format!("device authorization failed status={status} {data}"));
    }
    let device_code = data.get("device_code").and_then(Value::as_str).unwrap_or("");
    let user_code = data.get("user_code").and_then(Value::as_str).unwrap_or("");
    let verification = data
        .get("verification_uri_complete")
        .or_else(|| data.get("verification_uri"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if device_code.is_empty() || user_code.is_empty() || verification.is_empty() {
        return Err(format!("invalid device authorization response: {data}"));
    }
    let interval = data.get("interval").and_then(Value::as_i64).unwrap_or(5).max(1);
    let expires_in = data.get("expires_in").and_then(Value::as_i64).unwrap_or(600);
    save_json(
        &p.pending,
        &json!({"url": verification, "code": user_code,
                "expires_at": now_s() + expires_in}),
    )?;
    println!("Open: {verification}");
    println!("Code: {user_code}");
    eprintln!("[muse-http-bridge] waiting for browser approval...");

    let deadline = now_s() + expires_in;
    let mut delay = interval;
    tokio::time::sleep(std::time::Duration::from_secs(delay as u64)).await;
    while now_s() < deadline {
        let (status, data) = post_form(
            client,
            DEVICE_TOKEN_URL,
            &[
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
                ("device_code", device_code),
                ("client_id", CLIENT_ID),
            ],
        )
        .await?;
        if status == 200 {
            if let Some(token) = data.get("access_token").and_then(Value::as_str) {
                if !token.is_empty() {
                    save_json(
                        &p.identity,
                        &json!({"identity_token": token, "obtained_at": now_s()}),
                    )?;
                    let _ = fs::remove_file(&p.pending);
                    let key = mint(client, token).await?;
                    let exp = store_key(&p, &key)?;
                    eprintln!(
                        "[muse-http-bridge] signed in; key expires {}",
                        format_time(exp)
                    );
                    return Ok(());
                }
            }
        }
        match data.get("error").and_then(Value::as_str) {
            Some("slow_down") => delay += 5,
            Some("authorization_pending") => {}
            Some("access_denied") => return Err("login denied in browser".into()),
            Some("expired_token") => {
                return Err("device code expired; run login again".into())
            }
            _ => return Err(format!("token poll failed status={status} {data}")),
        }
        tokio::time::sleep(std::time::Duration::from_secs(delay as u64)).await;
    }
    Err("timed out waiting for approval; run login again".into())
}

/// Format epoch seconds as `YYYY-MM-DD HH:MM` in UTC.
pub fn format_time(epoch_s: i64) -> String {
    let days = epoch_s.div_euclid(86400);
    let secs = epoch_s.rem_euclid(86400);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02} UTC",
        secs / 3600,
        (secs % 3600) / 60
    )
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_time_known() {
        assert_eq!(format_time(0), "1970-01-01 00:00 UTC");
        assert_eq!(format_time(1767225600), "2026-01-01 00:00 UTC");
    }
}
