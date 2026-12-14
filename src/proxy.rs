//! Alias proxy: native Responses clients (fx, smelt) <-> Meta Model API.
//!
//! Renames colliding tool names on the way out and back, injects a
//! freshly minted subscription key, drops reasoning items (the fx
//! Responses client conflicts on them), remaps `output_index`, and
//! passes SSE through line by line.

use crate::alias;
use crate::auth;
use futures_util::StreamExt;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const UPSTREAM: &str = "https://api.meta.ai/v1";

struct State {
    http: reqwest::Client,
    aliases: HashMap<String, String>,
}

fn log(msg: &str) {
    eprintln!("[muse-http-bridge] {msg}");
}

pub async fn run() -> Result<(), String> {
    let port: u16 = std::env::var("MUSE_PROXY_PORT")
        .or_else(|_| std::env::var("FX_MUSE_PROXY_PORT"))
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(48174);
    let state = Arc::new(State {
        http: reqwest::Client::new(),
        aliases: alias::alias_map(),
    });
    let listener = TcpListener::bind(("127.0.0.1", port))
        .await
        .map_err(|e| e.to_string())?;
    log(&format!("proxy listening on http://127.0.0.1:{port}/v1"));
    loop {
        let (stream, _) = listener.accept().await.map_err(|e| e.to_string())?;
        let st = state.clone();
        tokio::spawn(async move {
            let _ = handle(stream, st).await;
        });
    }
}

async fn send_json(stream: &mut TcpStream, code: u16, body: &Value) -> std::io::Result<()> {
    let data = serde_json::to_vec(body).unwrap_or_default();
    let head = format!(
        "HTTP/1.1 {code}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        data.len()
    );
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(&data).await
}

async fn send_raw(
    stream: &mut TcpStream,
    code: u16,
    content_type: &str,
    data: &[u8],
) -> std::io::Result<()> {
    let head = format!(
        "HTTP/1.1 {code}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        data.len()
    );
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(data).await
}

struct Request {
    method: String,
    path: String,
    body: Vec<u8>,
}

async fn read_request(stream: &mut TcpStream) -> Option<Request> {
    let mut buf: Vec<u8> = Vec::with_capacity(16384);
    let mut chunk = [0u8; 8192];
    let header_end;
    loop {
        if let Some(pos) = find(&buf, b"\r\n\r\n") {
            header_end = pos + 4;
            break;
        }
        match stream.read(&mut chunk).await {
            Ok(0) => return None,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(_) => return None,
        }
        if buf.len() > 1_000_000 {
            return None;
        }
    }
    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let mut lines = head.lines();
    let first = lines.next()?;
    let mut parts = first.split_whitespace();
    let method = parts.next()?.to_string();
    let path = parts.next()?.to_string();
    let mut content_length = 0usize;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case("content-length") {
                content_length = v.trim().parse().unwrap_or(0);
            }
        }
    }
    let mut body = buf.split_off(header_end);
    while body.len() < content_length {
        match stream.read(&mut chunk).await {
            Ok(0) => break,
            Ok(n) => body.extend_from_slice(&chunk[..n]),
            Err(_) => break,
        }
    }
    body.truncate(content_length);
    Some(Request { method, path, body })
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|w| w == needle)
}

async fn handle(mut stream: TcpStream, state: Arc<State>) -> std::io::Result<()> {
    let Some(req) = read_request(&mut stream).await else {
        return Ok(());
    };
    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/healthz") | ("GET", "/v1/healthz") => {
            send_json(&mut stream, 200, &serde_json::json!({"status": "ok"})).await
        }
        ("GET", "/v1/models") | ("GET", "/models") => {
            proxy_get_models(&mut stream, &state).await
        }
        ("POST", "/v1/responses") | ("POST", "/responses") => {
            proxy_responses(&mut stream, &state, &req.body).await
        }
        _ => {
            send_json(
                &mut stream,
                404,
                &serde_json::json!({"error": {"message": "not found", "type": "not_found"}}),
            )
            .await
        }
    }
}

async fn get_key(state: &State, stream: &mut TcpStream, force: bool) -> Option<String> {
    match auth::ensure_key(&state.http, force).await {
        Ok(key) => Some(key),
        Err(e) => {
            log(&format!("get_key failed: {e}"));
            let _ = send_json(
                stream,
                502,
                &serde_json::json!({"error": {"message": format!("proxy key error: {e}"),
                                              "type": "server_error"}}),
            )
            .await;
            None
        }
    }
}

async fn proxy_get_models(stream: &mut TcpStream, state: &State) -> std::io::Result<()> {
    let Some(key) = get_key(state, stream, false).await else {
        return Ok(());
    };
    let resp = state
        .http
        .get(format!("{UPSTREAM}/models"))
        .header("Authorization", format!("Bearer {key}"))
        .header("x-api-version", "1.0.0")
        .send()
        .await;
    match resp {
        Ok(r) => {
            let code = r.status().as_u16();
            let data = r.bytes().await.unwrap_or_default();
            send_raw(stream, code, "application/json", &data).await
        }
        Err(e) => {
            send_json(
                stream,
                502,
                &serde_json::json!({"error": {"message": e.to_string(), "type": "server_error"}}),
            )
            .await
        }
    }
}

async fn upstream_post(
    state: &State,
    key: &str,
    body: &Value,
) -> Result<reqwest::Response, reqwest::Error> {
    state
        .http
        .post(format!("{UPSTREAM}/responses"))
        .header("Authorization", format!("Bearer {key}"))
        .header("x-api-version", "1.0.0")
        .json(body)
        .send()
        .await
}

async fn proxy_responses(
    stream: &mut TcpStream,
    state: &State,
    raw_body: &[u8],
) -> std::io::Result<()> {
    let mut body: Value = match serde_json::from_slice(raw_body) {
        Ok(v) => v,
        Err(e) => {
            return send_json(
                stream,
                400,
                &serde_json::json!({"error": {"message": format!("bad json: {e}"),
                                              "type": "invalid_request"}}),
            )
            .await;
        }
    };
    let reverse = alias::rename_request(&mut body, &state.aliases);
    let streaming = body.get("stream").and_then(Value::as_bool).unwrap_or(false);
    let tools: Vec<String> = body
        .get("tools")
        .and_then(Value::as_array)
        .map(|ts| {
            ts.iter()
                .filter_map(|t| t.get("name").and_then(Value::as_str).map(str::to_string))
                .take(20)
                .collect()
        })
        .unwrap_or_default();
    log(&format!("tools: {tools:?}"));

    let Some(key) = get_key(state, stream, false).await else {
        return Ok(());
    };
    let mut resp = match upstream_post(state, &key, &body).await {
        Ok(r) => r,
        Err(e) => {
            return send_json(
                stream,
                502,
                &serde_json::json!({"error": {"message": e.to_string(), "type": "server_error"}}),
            )
            .await;
        }
    };
    if !resp.status().is_success() {
        let code = resp.status().as_u16();
        let raw = resp.bytes().await.unwrap_or_default();
        let attestation = raw
            .windows(b"client_attestation_denied".len())
            .any(|w| w == b"client_attestation_denied");
        if (code == 401 || code == 403) && !attestation {
            // Possibly an expired minted key: remint once and retry.
            if let Some(key2) = get_key(state, stream, true).await {
                match upstream_post(state, &key2, &body).await {
                    Ok(r2) => {
                        resp = r2;
                    }
                    Err(e) => {
                        return send_json(
                            stream,
                            502,
                            &serde_json::json!({"error": {"message": e.to_string(),
                                                          "type": "server_error"}}),
                        )
                        .await;
                    }
                }
            } else {
                return Ok(());
            }
        } else {
            return send_raw(stream, code, "application/json", &raw).await;
        }
        if !resp.status().is_success() {
            let code = resp.status().as_u16();
            let raw = resp.bytes().await.unwrap_or_default();
            return send_raw(stream, code, "application/json", &raw).await;
        }
    }
    if streaming {
        stream_sse(stream, resp, &reverse).await
    } else {
        let code = resp.status().as_u16();
        let raw = resp.bytes().await.unwrap_or_default();
        let mut out = raw.to_vec();
        if let Ok(mut obj) = serde_json::from_slice::<Value>(&raw) {
            if let Some(output) = obj.get_mut("output").and_then(Value::as_array_mut) {
                alias::drop_reasoning_output(output);
            }
            if !reverse.is_empty() {
                alias::rename_response_names(&mut obj, &reverse);
            }
            out = serde_json::to_vec(&obj).unwrap_or(out);
        }
        send_raw(stream, code, "application/json", &out).await
    }
}

/// Forward an SSE stream line by line: drop reasoning events, remap
/// `output_index` contiguously, restore tool names. Client disconnects
/// end the forward quietly.
async fn stream_sse(
    stream: &mut TcpStream,
    resp: reqwest::Response,
    reverse: &HashMap<String, String>,
) -> std::io::Result<()> {
    stream
        .write_all(
            b"HTTP/1.1 200\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n",
        )
        .await?;
    let mut source = resp.bytes_stream();
    let mut pending: Vec<u8> = Vec::new();
    let mut index_map: HashMap<i64, i64> = HashMap::new();
    while let Some(chunk) = source.next().await {
        let Ok(bytes) = chunk else { break };
        pending.extend_from_slice(&bytes);
        while let Some(pos) = find(&pending, b"\n") {
            let line: Vec<u8> = pending.drain(..=pos).collect();
            let text = String::from_utf8_lossy(&line).trim_end().to_string();
            let out_line = transform_sse_line(&text, reverse, &mut index_map);
            if let Some(out) = out_line {
                if stream.write_all(format!("{out}\n").as_bytes()).await.is_err() {
                    log("client disconnected mid-stream");
                    return Ok(());
                }
                let _ = stream.flush().await;
            }
        }
    }
    Ok(())
}

fn transform_sse_line(
    line: &str,
    reverse: &HashMap<String, String>,
    index_map: &mut HashMap<i64, i64>,
) -> Option<String> {
    let Some(data) = line.strip_prefix("data:") else {
        return Some(line.to_string());
    };
    let payload = data.trim();
    if payload.is_empty() || payload == "[DONE]" {
        return Some(line.to_string());
    }
    let Ok(mut evt) = serde_json::from_str::<Value>(payload) else {
        return Some(line.to_string());
    };
    let Some(obj) = evt.as_object_mut() else {
        return Some(line.to_string());
    };
    if alias::is_reasoning_event(obj) {
        return None;
    }
    if let Some(oi) = obj.get("output_index").and_then(Value::as_i64) {
        let next = index_map.len() as i64;
        let mapped = *index_map.entry(oi).or_insert(next);
        obj.insert("output_index".to_string(), Value::from(mapped));
    }
    if let Some(output) = obj
        .get_mut("response")
        .and_then(|r| r.get_mut("output"))
        .and_then(Value::as_array_mut)
    {
        alias::drop_reasoning_output(output);
    }
    if !reverse.is_empty() {
        alias::rename_response_names(&mut evt, reverse);
    }
    Some(format!("data: {}", serde_json::to_string(&evt).unwrap_or_default()))
}
