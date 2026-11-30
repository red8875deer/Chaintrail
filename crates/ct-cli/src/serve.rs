//! `chaintrail serve`: the app's interface over HTTP on this computer only.
//!
//! Used for browser-based development and testing of the UI, and by anyone who prefers a
//! browser to the desktop app. It listens on 127.0.0.1 only and every request must carry
//! a random token printed at startup, so other websites cannot use it.
//!
//! API: `POST /api/<command>` with the command's request as JSON; the same commands and
//! shapes as the desktop app (`ct_service::views`).

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use ct_service::{AppService, ErrorKind, ServiceError};
use serde::de::DeserializeOwned;
use serde_json::Value;
use tower_http::services::{ServeDir, ServeFile};

pub const TOKEN_HEADER: &str = "x-chaintrail-token";
/// Names a running trace so the page can ask for its progress or stop it.
pub const TRACE_ID_HEADER: &str = "x-chaintrail-trace-id";

/// Largest request body: a case export with several large traces.
const MAX_BODY: usize = 256 * 1024 * 1024;

/// A trace in progress: its latest progress, and the flag that stops it.
struct TraceRun {
    stop: AtomicBool,
    progress: Mutex<Option<ct_trace::Progress>>,
    /// Stopped before it started (the Stop request arrived first): kept briefly, so the
    /// trace stops as soon as it starts.
    early: AtomicBool,
    since: std::time::Instant,
}

impl TraceRun {
    fn new(stopped: bool) -> Self {
        TraceRun {
            stop: AtomicBool::new(stopped),
            progress: Mutex::new(None),
            early: AtomicBool::new(stopped),
            since: std::time::Instant::now(),
        }
    }
}

/// An early Stop is remembered this long for its trace to start.
const EARLY_STOP_KEEP: std::time::Duration = std::time::Duration::from_secs(60);

/// Removes a trace from the registry when its request ends, however it ends (finished,
/// failed, or the connection dropped), and only if the entry is still this trace's.
struct Registration<'a> {
    traces: &'a Mutex<HashMap<String, Arc<TraceRun>>>,
    id: Option<String>,
    run: Arc<TraceRun>,
}

impl Drop for Registration<'_> {
    fn drop(&mut self) {
        if let Some(id) = &self.id {
            let mut t = self.traces.lock().unwrap();
            if t.get(id).is_some_and(|r| Arc::ptr_eq(r, &self.run)) {
                t.remove(id);
            }
        }
    }
}

struct AppState {
    service: AppService,
    token: String,
    traces: Mutex<HashMap<String, Arc<TraceRun>>>,
}

#[derive(serde::Deserialize)]
struct TraceIdRequest {
    id: String,
}

/// Entries kept in the trace registry at most (running traces and early stops).
const MAX_TRACES: usize = 1_000;

/// A short id from the page: letters, digits and dashes.
fn valid_trace_id(v: &str) -> bool {
    !v.is_empty() && v.len() <= 64 && v.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

pub fn new_token() -> Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|e| anyhow::anyhow!("random token: {e}"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

pub fn router(service: AppService, token: String, ui_dir: Option<PathBuf>) -> Router {
    let state = Arc::new(AppState {
        service,
        token,
        traces: Mutex::new(HashMap::new()),
    });
    // Saving a large trace into a case, or importing a case, sends the whole result (axum's
    // default limit is 2 MiB).
    let api = Router::new()
        .route("/api/{command}", post(api))
        .layer(axum::extract::DefaultBodyLimit::max(MAX_BODY))
        .with_state(state);
    let app = match ui_dir {
        Some(dir) => {
            let index = dir.join("index.html");
            api.fallback_service(ServeDir::new(dir).fallback(ServeFile::new(index)))
        }
        None => api,
    };
    app.layer(axum::middleware::map_response(security_headers))
}

/// The page may load only its own files, never be framed by another site, and its files are
/// never reinterpreted as another type.
async fn security_headers(mut res: Response) -> Response {
    let h = res.headers_mut();
    h.insert(
        "content-security-policy",
        axum::http::HeaderValue::from_static(
            "default-src 'self'; img-src 'self' data: blob:; style-src 'self' 'unsafe-inline'; \
             object-src 'none'; base-uri 'none'; frame-ancestors 'none'",
        ),
    );
    h.insert(
        "x-frame-options",
        axum::http::HeaderValue::from_static("DENY"),
    );
    h.insert(
        "x-content-type-options",
        axum::http::HeaderValue::from_static("nosniff"),
    );
    h.insert(
        "referrer-policy",
        axum::http::HeaderValue::from_static("no-referrer"),
    );
    res
}

/// Only this computer's own names: a page on another site that rebinds its domain to
/// 127.0.0.1 sends its own name as Host and is refused (the token is a second line).
fn local_host(headers: &HeaderMap) -> bool {
    headers
        .get(axum::http::header::HOST)
        .and_then(|v| v.to_str().ok())
        .is_some_and(is_local_name)
}

/// "localhost", "127.0.0.1" or "[::1]", with or without a port, in any letter case.
fn is_local_name(host: &str) -> bool {
    let name = if let Some(rest) = host.strip_prefix('[') {
        // [IPv6]:port
        match rest.split_once(']') {
            Some((ip, port)) if port.is_empty() || is_port(port) => format!("[{ip}]"),
            _ => return false,
        }
    } else {
        match host.rsplit_once(':') {
            Some((name, port)) if is_port(port) => name.to_string(),
            Some(_) => return false,
            None => host.to_string(),
        }
    };
    let name = name.to_ascii_lowercase();
    matches!(
        name.trim_end_matches('.'),
        "127.0.0.1" | "localhost" | "[::1]"
    )
}

fn is_port(s: &str) -> bool {
    let p = s.strip_prefix(':').unwrap_or(s);
    !p.is_empty() && p.len() <= 5 && p.bytes().all(|b| b.is_ascii_digit())
}

pub async fn run(
    service: AppService,
    port: u16,
    ui_dir: Option<PathBuf>,
    token: String,
) -> Result<()> {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .with_context(|| format!("listening on {addr}"))?;
    let has_ui = ui_dir.is_some();
    let app = router(service, token.clone(), ui_dir);
    if has_ui {
        eprintln!("ChainTrail is running. Open: http://{addr}/#token={token}");
    } else {
        eprintln!("ChainTrail API on http://{addr}/api/<command> (header {TOKEN_HEADER}: {token})");
        eprintln!("No UI folder found; build it with `npm run build` in app/ui or pass --ui DIR.");
    }
    eprintln!("Only this computer can connect. Press Ctrl+C to stop.");
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}

fn parse<T: DeserializeOwned>(body: &Bytes) -> Result<T, ServiceError> {
    let body: &[u8] = if body.is_empty() { b"{}" } else { body };
    serde_json::from_slice(body).map_err(|e| ServiceError::invalid(format!("bad request: {e}")))
}

fn json<T: serde::Serialize>(v: T) -> Result<Value, ServiceError> {
    serde_json::to_value(v).map_err(|e| ServiceError::internal(e.to_string()))
}

/// Parses the request and runs service work that reads and writes files (and may wait for
/// another window's lock) on the blocking thread pool, so other requests (a trace's
/// progress, its Stop) are never held up behind it. A large body is parsed there too.
async fn blocking<R, T>(
    state: &Arc<AppState>,
    body: &Bytes,
    work: impl FnOnce(&AppService, R) -> Result<T, ServiceError> + Send + 'static,
) -> Result<Value, ServiceError>
where
    R: DeserializeOwned + Send + 'static,
    T: serde::Serialize + Send + 'static,
{
    let (state, body) = (state.clone(), body.clone());
    tokio::task::spawn_blocking(move || {
        let req = parse::<R>(&body)?;
        json(work(&state.service, req)?)
    })
    .await
    .map_err(|e| ServiceError::internal(format!("the request stopped unexpectedly: {e}")))?
}

async fn api(
    State(state): State<Arc<AppState>>,
    Path(command): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let authorised = headers
        .get(TOKEN_HEADER)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|t| constant_time_eq(t.as_bytes(), state.token.as_bytes()));
    if !authorised {
        return (StatusCode::UNAUTHORIZED, "missing or wrong token").into_response();
    }
    if !local_host(&headers) {
        return (
            StatusCode::FORBIDDEN,
            "only this computer may use ChainTrail",
        )
            .into_response();
    }
    let s = &state.service;
    let result = match command.as_str() {
        "status" => json(s.status()),
        "resolve" => match parse(&body) {
            Ok(r) => s.resolve(r).await.and_then(json),
            Err(e) => Err(e),
        },
        "btc_address" => match parse(&body) {
            Ok(r) => s.btc_address(r).await.and_then(json),
            Err(e) => Err(e),
        },
        "btc_tx" => match parse(&body) {
            Ok(r) => s.btc_tx(r).await.and_then(json),
            Err(e) => Err(e),
        },
        "btc_trace" => match parse(&body) {
            Ok(r) => {
                // A short id from the page (letters, digits, dashes) to follow this trace.
                let id = headers
                    .get(TRACE_ID_HEADER)
                    .and_then(|v| v.to_str().ok())
                    .filter(|v| valid_trace_id(v))
                    .map(str::to_owned);
                // A Stop that arrived before this request is honoured.
                let run = match &id {
                    Some(id) => {
                        let mut t = state.traces.lock().unwrap();
                        match t.get(id) {
                            Some(r) if r.early.swap(false, Ordering::Relaxed) => r.clone(),
                            _ => {
                                let r = Arc::new(TraceRun::new(false));
                                t.insert(id.clone(), r.clone());
                                r
                            }
                        }
                    }
                    None => Arc::new(TraceRun::new(false)),
                };
                let _registered = Registration {
                    traces: &state.traces,
                    id: id.clone(),
                    run: run.clone(),
                };
                let progress_run = run.clone();
                s.btc_trace_stoppable(
                    r,
                    &mut move |p| *progress_run.progress.lock().unwrap() = Some(p),
                    &run.stop,
                )
                .await
                .and_then(json)
            }
            Err(e) => Err(e),
        },
        // Progress of a running trace (null when it is not running).
        "trace_progress" => match parse::<TraceIdRequest>(&body) {
            Ok(r) => {
                let run = state.traces.lock().unwrap().get(&r.id).cloned();
                Ok(match run.and_then(|run| *run.progress.lock().unwrap()) {
                    Some(p) => serde_json::json!({
                        "txs_examined": p.txs_examined,
                        "pending": p.pending,
                        "leads": p.leads,
                    }),
                    None => Value::Null,
                })
            }
            Err(e) => Err(e),
        },
        // Stop a running trace: it ends early with what it found.
        "trace_stop" => match parse::<TraceIdRequest>(&body) {
            Ok(r) => {
                let mut t = state.traces.lock().unwrap();
                // Early stops that no trace picked up are forgotten after a while.
                t.retain(|_, run| {
                    !run.early.load(Ordering::Relaxed) || run.since.elapsed() < EARLY_STOP_KEEP
                });
                match t.get(&r.id) {
                    Some(run) => run.stop.store(true, Ordering::Relaxed),
                    // Not started yet: remember the Stop for when it does.
                    None if valid_trace_id(&r.id) && t.len() < MAX_TRACES => {
                        t.insert(r.id.clone(), Arc::new(TraceRun::new(true)));
                    }
                    None => {}
                }
                Ok(serde_json::json!({}))
            }
            Err(e) => Err(e),
        },
        "account_tx" => match parse(&body) {
            Ok(r) => s.account_tx(r).await.and_then(json),
            Err(e) => Err(e),
        },
        "account_address" => match parse(&body) {
            Ok(r) => s.account_address(r).await.and_then(json),
            Err(e) => Err(e),
        },
        "account_trace" => match parse(&body) {
            Ok(r) => {
                let id = headers
                    .get(TRACE_ID_HEADER)
                    .and_then(|v| v.to_str().ok())
                    .filter(|v| valid_trace_id(v))
                    .map(str::to_owned);
                let run = match &id {
                    Some(id) => {
                        let mut t = state.traces.lock().unwrap();
                        match t.get(id) {
                            Some(r) if r.early.swap(false, Ordering::Relaxed) => r.clone(),
                            _ => {
                                let r = Arc::new(TraceRun::new(false));
                                t.insert(id.clone(), r.clone());
                                r
                            }
                        }
                    }
                    None => Arc::new(TraceRun::new(false)),
                };
                let _registered = Registration {
                    traces: &state.traces,
                    id: id.clone(),
                    run: run.clone(),
                };
                let progress_run = run.clone();
                s.account_trace_stoppable(
                    r,
                    &mut move |p| *progress_run.progress.lock().unwrap() = Some(p),
                    &run.stop,
                )
                .await
                .and_then(json)
            }
            Err(e) => Err(e),
        },
        "label_lookup" => match parse(&body) {
            Ok(r) => s.label_lookup(r).and_then(json),
            Err(e) => Err(e),
        },
        "label_packs" => json(s.label_packs()),
        "label_add" => blocking(&state, &body, |s, r| s.label_add(r)).await,
        "update_ofac" => s.update_ofac().await.and_then(json),
        // Case files (ADR-0013).
        "case_list" => blocking(&state, &body, |s, _: Value| s.case_list()).await,
        "case_create" => blocking(&state, &body, |s, r| s.case_create(r)).await,
        "case_get" => blocking(&state, &body, |s, r| s.case_get(r)).await,
        "case_update" => blocking(&state, &body, |s, r| s.case_update(r)).await,
        "case_delete" => blocking(&state, &body, |s, r| s.case_delete(r)).await,
        "case_add_trace" => blocking(&state, &body, |s, r| s.case_add_trace(r)).await,
        "case_trace" => blocking(&state, &body, |s, r| s.case_trace(r)).await,
        "case_update_trace" => blocking(&state, &body, |s, r| s.case_update_trace(r)).await,
        "case_remove_trace" => blocking(&state, &body, |s, r| s.case_remove_trace(r)).await,
        "case_annotate" => blocking(&state, &body, |s, r| s.case_annotate(r)).await,
        "case_export" => blocking(&state, &body, |s, r| s.case_export(r)).await,
        "case_import" => blocking(&state, &body, |s, r| s.case_import(r)).await,
        other => Err(ServiceError::new(
            ErrorKind::NotFound,
            format!("unknown command: {other}"),
        )),
    };
    match result {
        Ok(v) => axum::Json(v).into_response(),
        Err(e) => {
            let status = match e.kind {
                ErrorKind::InvalidInput => StatusCode::BAD_REQUEST,
                ErrorKind::NotFound => StatusCode::NOT_FOUND,
                ErrorKind::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
                // 499: the client stopped the request (nginx's convention).
                ErrorKind::Cancelled => {
                    StatusCode::from_u16(499).unwrap_or(StatusCode::BAD_REQUEST)
                }
                ErrorKind::Conflict => StatusCode::CONFLICT,
                ErrorKind::Internal => StatusCode::INTERNAL_SERVER_ERROR,
            };
            (status, axum::Json(e)).into_response()
        }
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use ct_service::ServiceConfig;
    use ct_trace::testing::{MemoryBitcoin, addr, tx, txid};

    async fn start() -> (String, String) {
        let t1 = tx(
            &txid(1),
            100,
            &[(&txid(900), 0, &addr(1), 100_010_000)],
            &[(&addr(2), 100_000_000)],
        );
        let service = AppService::with_provider(
            Box::new(MemoryBitcoin::new([t1])),
            ServiceConfig::default(),
            None,
        )
        .unwrap();
        let token = new_token().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = router(service, token.clone(), None);
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (format!("http://{addr}"), token)
    }

    async fn post(base: &str, cmd: &str, token: Option<&str>, body: &str) -> (u16, String) {
        post_with(base, cmd, token, body, "").await
    }

    async fn post_with(
        base: &str,
        cmd: &str,
        token: Option<&str>,
        body: &str,
        extra: &str,
    ) -> (u16, String) {
        // Minimal HTTP/1.1 client over a raw socket, to avoid a test-only HTTP dependency.
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let host = base.trim_start_matches("http://");
        let mut s = tokio::net::TcpStream::connect(host).await.unwrap();
        let auth = token
            .map(|t| format!("{TOKEN_HEADER}: {t}\r\n"))
            .unwrap_or_default();
        let req = format!(
            "POST /api/{cmd} HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\n{auth}{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        s.write_all(req.as_bytes()).await.unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).await.unwrap();
        let status: u16 = out[9..12].parse().unwrap();
        let body = out.split("\r\n\r\n").nth(1).unwrap_or("").to_string();
        (status, body)
    }

    #[tokio::test]
    async fn requires_token() {
        let (base, _) = start().await;
        assert_eq!(post(&base, "status", None, "").await.0, 401);
        assert_eq!(post(&base, "status", Some("wrong"), "").await.0, 401);
    }

    #[tokio::test]
    async fn commands_and_errors() {
        let (base, token) = start().await;
        let (code, body) = post(&base, "status", Some(&token), "").await;
        assert_eq!(code, 200, "{body}");
        assert!(body.contains("labelled_addresses"));

        let (code, body) = post(
            &base,
            "btc_tx",
            Some(&token),
            &format!(r#"{{"txid":"{}"}}"#, txid(1)),
        )
        .await;
        assert_eq!(code, 200, "{body}");
        assert!(body.contains("\"outputs\""));

        let (code, body) = post(&base, "resolve", Some(&token), r#"{"query":"nonsense"}"#).await;
        assert_eq!(code, 400);
        assert!(body.contains("invalid_input"));

        let (code, _) = post(&base, "nope", Some(&token), "").await;
        assert_eq!(code, 404);
    }

    #[tokio::test]
    async fn a_stop_sent_before_the_trace_starts_is_honoured() {
        let (base, token) = start().await;
        let (code, _) = post(&base, "trace_stop", Some(&token), r#"{"id":"early-1"}"#).await;
        assert_eq!(code, 200);
        let (_, body) = post_with(
            &base,
            "btc_trace",
            Some(&token),
            &format!(r#"{{"txid":"{}","vout":0,"direction":"forward"}}"#, txid(1)),
            &format!("{TRACE_ID_HEADER}: early-1\r\n"),
        )
        .await;
        // Stopped before anything was fetched: the request ends as cancelled.
        assert!(body.contains(r#""kind":"cancelled""#), "{body}");
        // The registry is cleaned up when the request ends.
        let (_, body) = post(&base, "trace_progress", Some(&token), r#"{"id":"early-1"}"#).await;
        assert_eq!(body, "null");
        // A later trace with another id is not affected.
        let (code, body) = post_with(
            &base,
            "btc_trace",
            Some(&token),
            &format!(r#"{{"txid":"{}","vout":0,"direction":"forward"}}"#, txid(1)),
            &format!("{TRACE_ID_HEADER}: other-2\r\n"),
        )
        .await;
        assert_eq!(code, 200, "{body}");
        assert!(!body.contains("stopped"), "{body}");
    }

    #[test]
    fn local_host_names() {
        for ok in [
            "localhost",
            "LOCALHOST:7979",
            "127.0.0.1:7979",
            "127.0.0.1",
            "[::1]",
            "[::1]:7979",
            "localhost.:80",
        ] {
            assert!(is_local_name(ok), "{ok}");
        }
        for bad in [
            "evil.example:7979",
            "127.0.0.1.evil.example",
            "localhost:abc",
            "[::2]:7979",
            "[::1]x",
            "",
        ] {
            assert!(!is_local_name(bad), "{bad}");
        }
    }

    /// Cases go through the same API: a large trace fits in a request, and a note changed in
    /// another window is a 409 Conflict, not a silent overwrite.
    #[tokio::test]
    async fn cases_over_the_api() {
        let cases = std::env::temp_dir().join(format!(
            "ct-serve-cases-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let t1 = tx(
            &txid(1),
            100,
            &[(&txid(900), 0, &addr(1), 100_010_000)],
            &[(&addr(2), 100_000_000)],
        );
        let service = AppService::with_provider(
            Box::new(MemoryBitcoin::new([t1])),
            ServiceConfig {
                cases: Some(cases.clone()),
                ..Default::default()
            },
            None,
        )
        .unwrap();
        let token = new_token().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let app = router(service, token.clone(), None);
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let t = Some(token.as_str());

        let (status, body) = post(&base, "case_create", t, r#"{"title":"Case"}"#).await;
        assert_eq!(status, 200, "{body}");
        let id = serde_json::from_str::<Value>(&body).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        let request = serde_json::json!({ "txid": txid(1), "direction": "forward", "min_sats": 1, "check_addresses": false });
        let (status, trace) = post(&base, "btc_trace", t, &request.to_string()).await;
        assert_eq!(status, 200, "{trace}");
        // Padded past axum's default 2 MiB limit (unknown fields are kept as they are).
        let mut view: Value = serde_json::from_str(&trace).unwrap();
        view["padding"] = Value::String("x".repeat(3 * 1024 * 1024));
        let add =
            serde_json::json!({ "id": id, "kind": "bitcoin", "request": request, "view": view });
        let (status, body) = post(&base, "case_add_trace", t, &add.to_string()).await;
        assert_eq!(status, 200, "{}", &body[..body.len().min(300)]);
        let (status, body) = post(
            &base,
            "case_trace",
            t,
            &serde_json::json!({ "id": id, "trace": "t1" }).to_string(),
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["view"], view);

        let notes = |text: &str, previous: &str| {
            serde_json::json!({ "id": id, "notes": text, "previous_notes": previous }).to_string()
        };
        assert_eq!(post(&base, "case_update", t, &notes("a", "")).await.0, 200);
        let (status, body) = post(&base, "case_update", t, &notes("b", "")).await;
        assert_eq!(status, 409, "{body}");
        assert!(body.contains("\"conflict\""), "{body}");
        // The token is needed here too.
        assert_eq!(post(&base, "case_list", None, "{}").await.0, 401);
        let (status, body) = post(&base, "case_list", t, "{}").await;
        assert_eq!(status, 200);
        assert_eq!(
            serde_json::from_str::<Value>(&body).unwrap()["cases"][0]["traces"],
            1
        );
        let _ = std::fs::remove_dir_all(&cases);
    }
}
