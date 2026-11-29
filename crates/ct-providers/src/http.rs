//! Shared HTTP client: per-host rate limiting, retries with backoff, JSON decoding.
//!
//! Free APIs rarely publish limits, so the defaults are conservative. Being polite keeps
//! them free for everyone.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use reqwest::StatusCode;
use reqwest::header::RETRY_AFTER;
use serde::de::DeserializeOwned;
use tokio::sync::Mutex;
use tokio::time::{Instant, sleep, sleep_until};

use crate::error::{ProviderError, Result};

#[derive(Debug, Clone)]
pub struct HttpConfig {
    /// Minimum gap between requests to the same host.
    pub min_interval: Duration,
    /// Per-host overrides of `min_interval`.
    pub host_intervals: HashMap<String, Duration>,
    pub timeout: Duration,
    /// Per-host overrides of `timeout` (a source that computes some answers on demand).
    pub host_timeouts: HashMap<String, Duration>,
    /// Retries after the first attempt for retryable failures (5xx, network).
    pub max_retries: u32,
    /// Retries after "too many requests" (429): more than for other failures, because free
    /// sources limit over windows longer than a few seconds and waiting beats failing.
    pub max_rate_limit_retries: u32,
    pub initial_backoff: Duration,
    pub user_agent: String,
}

impl Default for HttpConfig {
    fn default() -> Self {
        HttpConfig {
            min_interval: Duration::from_millis(250),
            host_intervals: HashMap::new(),
            timeout: Duration::from_secs(30),
            host_timeouts: HashMap::new(),
            max_retries: 4,
            max_rate_limit_retries: 6,
            initial_backoff: Duration::from_millis(750),
            user_agent: format!("chaintrail/{}", env!("CARGO_PKG_VERSION")),
        }
    }
}

/// Something that can GET a URL and return its body: the shared [`HttpClient`], or recorded
/// responses in tests. Adapters that page through several endpoints take this, so their
/// request logic can be tested offline against saved real responses.
#[async_trait]
pub trait Transport: Send + Sync {
    /// GET `url` and return the body. `source_name` names the data source in errors.
    async fn get_text(&self, source_name: &str, url: &str) -> Result<String>;
}

/// GET a URL through `transport` and decode JSON.
pub async fn get_json<T: DeserializeOwned>(
    transport: &dyn Transport,
    source_name: &str,
    url: &str,
) -> Result<T> {
    let body = transport.get_text(source_name, url).await?;
    decode_json(source_name, url, &body)
}

/// Decode a JSON body, reporting failures as a bad response from `source_name`.
pub fn decode_json<T: DeserializeOwned>(source_name: &str, url: &str, body: &str) -> Result<T> {
    serde_json::from_str(body).map_err(|e| ProviderError::BadResponse {
        source_name: source_name.to_string(),
        detail: format!("{e} (url: {url})"),
    })
}

#[async_trait]
impl Transport for HttpClient {
    async fn get_text(&self, source_name: &str, url: &str) -> Result<String> {
        HttpClient::get_text(self, source_name, url).await
    }
}

/// Cheap to clone; clones share connection pool and rate-limit state.
#[derive(Clone)]
pub struct HttpClient {
    inner: reqwest::Client,
    config: Arc<HttpConfig>,
    hosts: Arc<Mutex<HashMap<String, HostPace>>>,
}

/// Longest extra gap a refusing host gets between requests.
const MAX_EXTRA_GAP: Duration = Duration::from_secs(5);
/// Longest wait before a retry after "too many requests".
const MAX_BACKOFF: Duration = Duration::from_secs(30);

/// Request pacing for one host: when the next request may start, and the extra gap added
/// after the host said "too many requests" (doubled on each refusal, shrunk by a quarter on
/// each success), so a long trace slows down instead of being refused again and again.
#[derive(Debug, Clone, Copy)]
struct HostPace {
    next: Instant,
    extra: Duration,
}

impl HostPace {
    fn refused(&mut self, interval: Duration) {
        let step = interval.max(Duration::from_millis(100));
        self.extra = (self.extra * 2).max(step).min(MAX_EXTRA_GAP);
    }

    fn succeeded(&mut self) {
        self.extra = self.extra * 3 / 4;
        if self.extra < Duration::from_millis(10) {
            self.extra = Duration::ZERO;
        }
    }
}

impl HttpClient {
    pub fn new(config: HttpConfig) -> Result<Self> {
        let inner = reqwest::Client::builder()
            .user_agent(&config.user_agent)
            .timeout(config.timeout)
            .build()
            .map_err(|e| ProviderError::Unavailable {
                source_name: "http client".into(),
                detail: e.to_string(),
            })?;
        Ok(HttpClient {
            inner,
            config: Arc::new(config),
            hosts: Arc::new(Mutex::new(HashMap::new())),
        })
    }

    /// GET a URL and decode JSON.
    pub async fn get_json<T: DeserializeOwned>(&self, source_name: &str, url: &str) -> Result<T> {
        let body = self.get_text(source_name, url).await?;
        decode_json(source_name, url, &body)
    }

    /// GET a URL and return the body, retrying transient failures.
    pub async fn get_text(&self, source_name: &str, url: &str) -> Result<String> {
        let host = reqwest::Url::parse(url)
            .ok()
            .and_then(|u| u.host_str().map(str::to_string))
            .ok_or_else(|| ProviderError::InvalidInput(format!("bad url: {url}")))?;

        let mut backoff = self.config.initial_backoff;
        let mut attempt = 0;
        loop {
            self.wait_for_slot(&host).await;
            let mut request = self.inner.get(url);
            if let Some(t) = self.config.host_timeouts.get(&host) {
                request = request.timeout(*t);
            }
            let outcome = request.send().await;
            let retry_after = match outcome {
                Ok(resp) => {
                    let status = resp.status();
                    if status.is_success() {
                        self.pace(&host, |p, _| p.succeeded()).await;
                        return resp.text().await.map_err(|e| ProviderError::Unavailable {
                            source_name: source_name.to_string(),
                            detail: e.to_string(),
                        });
                    }
                    let retry_after = parse_retry_after(&resp);
                    let limited = status == StatusCode::TOO_MANY_REQUESTS;
                    if limited {
                        self.pace(&host, |p, interval| p.refused(interval)).await;
                    }
                    let retries = if limited {
                        self.config.max_rate_limit_retries
                    } else {
                        self.config.max_retries
                    };
                    if !(limited || status.is_server_error()) || attempt >= retries {
                        let body = resp.text().await.unwrap_or_default();
                        return Err(status_error(source_name, url, status, body));
                    }
                    tracing::debug!(%status, url, attempt, "retrying");
                    retry_after
                }
                Err(e) => {
                    if attempt >= self.config.max_retries {
                        return Err(ProviderError::Unavailable {
                            source_name: source_name.to_string(),
                            detail: e.to_string(),
                        });
                    }
                    tracing::debug!(error = %e, url, attempt, "retrying after network error");
                    None
                }
            };
            sleep(retry_after.unwrap_or(backoff).min(MAX_BACKOFF)).await;
            backoff = backoff.saturating_mul(2).min(MAX_BACKOFF);
            attempt += 1;
        }
    }

    fn interval(&self, host: &str) -> Duration {
        self.config
            .host_intervals
            .get(host)
            .copied()
            .unwrap_or(self.config.min_interval)
    }

    async fn pace(&self, host: &str, f: impl FnOnce(&mut HostPace, Duration)) {
        let interval = self.interval(host);
        let mut map = self.hosts.lock().await;
        let p = map.entry(host.to_string()).or_insert(HostPace {
            next: Instant::now(),
            extra: Duration::ZERO,
        });
        f(p, interval);
    }

    async fn wait_for_slot(&self, host: &str) {
        let interval = self.interval(host);
        let slot = {
            let mut map = self.hosts.lock().await;
            let now = Instant::now();
            let p = map.entry(host.to_string()).or_insert(HostPace {
                next: now,
                extra: Duration::ZERO,
            });
            let slot = p.next.max(now);
            p.next = slot + interval + p.extra;
            slot
        };
        sleep_until(slot).await;
    }
}

fn parse_retry_after(resp: &reqwest::Response) -> Option<Duration> {
    let secs: u64 = resp
        .headers()
        .get(RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim()
        .parse()
        .ok()?;
    // Cap so one bad header cannot stall a trace: with a second source to fall back on,
    // waiting minutes on this one helps no one.
    Some(Duration::from_secs(secs.min(15)))
}

fn status_error(source_name: &str, url: &str, status: StatusCode, body: String) -> ProviderError {
    let body: String = body.chars().take(300).collect();
    match status {
        StatusCode::NOT_FOUND => ProviderError::NotFound(url.to_string()),
        StatusCode::TOO_MANY_REQUESTS => ProviderError::RateLimited(source_name.to_string()),
        s if s.is_server_error() => ProviderError::Unavailable {
            source_name: source_name.to_string(),
            detail: format!("HTTP {s}: {body}"),
        },
        s => ProviderError::Rejected {
            source_name: source_name.to_string(),
            status: s.as_u16(),
            body,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusing_host_is_slowed_down_then_recovers() {
        let mut p = HostPace {
            next: Instant::now(),
            extra: Duration::ZERO,
        };
        let interval = Duration::from_millis(200);
        p.refused(interval);
        assert_eq!(p.extra, interval);
        p.refused(interval);
        assert_eq!(p.extra, interval * 2);
        for _ in 0..10 {
            p.refused(interval);
        }
        assert_eq!(p.extra, MAX_EXTRA_GAP);
        for _ in 0..40 {
            p.succeeded();
        }
        assert_eq!(p.extra, Duration::ZERO);
    }
}
