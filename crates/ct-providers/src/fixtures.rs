//! Test transport: answers requests from real responses saved under `tests/fixtures`.
//!
//! Each test has its own set: `tests/fixtures/<source>/<set>.index.json` maps every URL the
//! adapter requested to the file holding the saved response, so a test fails loudly (naming
//! the URL) when the adapter asks for anything it did not ask for when the set was recorded.
//! A response that was an HTTP 404 is saved as a file holding `NOT FOUND`.
//!
//! With `CT_RECORD_FIXTURES=1`, a URL missing from the set is fetched live once and added to
//! it (used only when writing a test; normal runs never touch the network).

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;

use async_trait::async_trait;

use crate::error::{ProviderError, Result};
use crate::http::{HttpClient, HttpConfig, Transport};

const NOT_FOUND: &str = "NOT FOUND";

pub(crate) struct Fixtures {
    dir: PathBuf,
    set: String,
    index: Mutex<BTreeMap<String, String>>,
    /// Every URL requested, in order.
    requests: Mutex<Vec<String>>,
    live: tokio::sync::OnceCell<HttpClient>,
}

impl Fixtures {
    /// The saved set `set` of `tests/fixtures/<source>`.
    pub(crate) fn new(source: &str, set: &str) -> Self {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(source);
        let index_path = dir.join(format!("{set}.index.json"));
        let index = match std::fs::read_to_string(&index_path) {
            Ok(s) => {
                serde_json::from_str(&s).unwrap_or_else(|e| panic!("{}: {e}", index_path.display()))
            }
            Err(_) => BTreeMap::new(),
        };
        Fixtures {
            dir,
            set: set.to_string(),
            index: Mutex::new(index),
            requests: Mutex::new(Vec::new()),
            live: tokio::sync::OnceCell::new(),
        }
    }

    /// Number of requests made so far whose URL contains `part`.
    pub(crate) fn requested(&self, part: &str) -> usize {
        self.requests
            .lock()
            .unwrap()
            .iter()
            .filter(|u| u.contains(part))
            .count()
    }

    fn recording() -> bool {
        std::env::var_os("CT_RECORD_FIXTURES").is_some()
    }

    fn file_name(&self, n: usize) -> String {
        format!("{}-{n:03}.json", self.set)
    }

    async fn record(&self, source_name: &str, url: &str) -> Result<String> {
        let http = self
            .live
            .get_or_try_init(|| async {
                HttpClient::new(HttpConfig {
                    min_interval: std::time::Duration::from_millis(700),
                    ..HttpConfig::default()
                })
            })
            .await?;
        let mut body = None;
        for _ in 0..6 {
            match http.get_text(source_name, url).await {
                Ok(b) if b.contains("Too many requests") => {
                    tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                }
                Ok(b) => {
                    body = Some(b);
                    break;
                }
                Err(ProviderError::NotFound(_)) => {
                    body = Some(NOT_FOUND.to_string());
                    break;
                }
                Err(e) => return Err(e),
            }
        }
        let body = body.expect("still rate limited while recording a fixture");
        let mut index = self.index.lock().unwrap();
        let file = self.file_name(index.len());
        std::fs::create_dir_all(&self.dir).expect("fixture dir");
        std::fs::write(self.dir.join(&file), &body).expect("write fixture");
        index.insert(url.to_string(), file);
        let index_path = self.dir.join(format!("{}.index.json", self.set));
        let json = serde_json::to_string_pretty(&*index).expect("index json");
        std::fs::write(index_path, json + "\n").expect("write index");
        Ok(body)
    }
}

#[async_trait]
impl Transport for Fixtures {
    async fn get_text(&self, source_name: &str, url: &str) -> Result<String> {
        self.requests.lock().unwrap().push(url.to_string());
        let file = self.index.lock().unwrap().get(url).cloned();
        let body = match file {
            Some(file) => {
                let path = self.dir.join(&file);
                std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
            }
            None if Self::recording() => self.record(source_name, url).await?,
            None => panic!(
                "no fixture for {url} in set {} (record with CT_RECORD_FIXTURES=1)",
                self.set
            ),
        };
        if body == NOT_FOUND {
            return Err(ProviderError::NotFound(url.to_string()));
        }
        Ok(body)
    }
}
