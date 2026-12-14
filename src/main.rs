//! muse-http-bridge: Muse subscription over native HTTP for smelt and fx.
//!
//! Subcommands:
//!   login   one-time device sign-in (browser approval)
//!   mint    print a fresh ~24h subscription key to stdout (shell export)
//!   proxy   alias proxy on 127.0.0.1:48174 (default when no subcommand)
//!   doctor  identity / key expiry / proxy health, without printing secrets

mod alias;
mod auth;
mod proxy;

use std::process::ExitCode;

fn usage() {
    println!(
        "muse-http-bridge\n\nUsage:\n  muse-http-bridge [proxy]   alias proxy on 127.0.0.1:48174\n  muse-http-bridge login     device sign-in\n  muse-http-bridge mint      print a fresh subscription key\n  muse-http-bridge doctor    status summary (no secrets)"
    );
}

async fn doctor(http: &reqwest::Client) -> Result<(), String> {
    let p = auth::paths();
    if p.identity.exists() {
        println!("identity: present");
    } else {
        println!("identity: MISSING - run first: muse-http-bridge login");
    }
    match auth::key_expires_at(&p) {
        Some(exp) => println!("key: valid until {}", auth::format_time(exp)),
        None => println!("key: no metadata - run: muse-http-bridge mint"),
    }
    let port = std::env::var("MUSE_PROXY_PORT")
        .or_else(|_| std::env::var("FX_MUSE_PROXY_PORT"))
        .unwrap_or_else(|_| "48174".to_string());
    match http
        .get(format!("http://127.0.0.1:{port}/healthz"))
        .send()
        .await
    {
        Ok(r) if r.status().is_success() => println!("proxy: running (127.0.0.1:{port})"),
        _ => println!("proxy: NO RESPONSE - start: muse-http-bridge proxy"),
    }
    Ok(())
}

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = args.first().map(String::as_str).unwrap_or("proxy");
    let http = reqwest::Client::new();
    let result = match cmd {
        "proxy" => proxy::run().await,
        "login" => auth::login(&http).await,
        "mint" => match auth::ensure_key(&http, false).await {
            Ok(key) => {
                println!("{key}");
                Ok(())
            }
            Err(e) => Err(e),
        },
        "doctor" => doctor(&http).await,
        "-h" | "--help" | "help" => {
            usage();
            Ok(())
        }
        other => {
            eprintln!("unknown subcommand: {other}");
            usage();
            return ExitCode::FAILURE;
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("[muse-http-bridge] error: {e}");
            ExitCode::FAILURE
        }
    }
}
