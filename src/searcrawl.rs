//! Phase 10: Optional SearCrawl Local Fallback Client (`SEARCRAWL_URL`).
//!
//! Strictly optional & external localhost HTTP service (never bundled!):
//!   - SearCrawl wrapper: MIT License (https://github.com/Bclound/searCrawl)
//!   - Crawl4AI: Apache-2.0
//!   - SearXNG: AGPL-3.0 (kept strictly as an optional external HTTP dependency!)
//!
//! Overrides SearCrawl's Chinese/week-only default (`baidu__general`) with explicit
//! global engines (`google__general,duckduckgo__general,bing__general,brave__general`).

use crate::search::worker::WorkerSearchHit;
use reqwest::Client;
use serde::Deserialize;
use std::time::Duration;

const MAX_EXTRACT_BYTES: usize = 2 * 1024 * 1024; // 2 MiB safety cap

#[derive(Debug, Deserialize)]
struct SearCrawlHit {
    url: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    content: String,
    #[serde(default)]
    markdown: String,
}

#[derive(Debug, Deserialize)]
struct SearCrawlResp {
    #[serde(default)]
    results: Vec<SearCrawlHit>,
}

pub struct SearCrawlClient {
    base_url: Option<String>,
    engines: String,
    client: Client,
}

impl SearCrawlClient {
    pub fn from_env() -> Self {
        let base_url = std::env::var("SEARCRAWL_URL")
            .ok()
            .map(|s| s.trim().trim_end_matches('/').to_string())
            .filter(|s| s.starts_with("http://") || s.starts_with("https://"));
        let engines = std::env::var("SEARCRAWL_ENGINES").unwrap_or_else(|_| {
            "google__general,duckduckgo__general,bing__general,brave__general".to_string()
        });
        let client = Client::builder()
            .timeout(Duration::from_secs(18))
            .connect_timeout(Duration::from_secs(3))
            .build()
            .expect("searcrawl client");
        Self {
            base_url,
            engines,
            client,
        }
    }

    pub fn is_configured(&self) -> bool {
        self.base_url.is_some()
    }

    pub async fn health_check(&self) -> bool {
        let Some(base) = &self.base_url else {
            return false;
        };
        let Ok(resp) = self
            .client
            .get(format!("{}/health", base))
            .timeout(Duration::from_secs(3))
            .send()
            .await
        else {
            return false;
        };
        resp.status().is_success()
    }

    /// Fallback search via SearCrawl with 1 controlled retry and empty-result rejection.
    pub async fn search_fallback(&self, query: &str, limit: usize) -> Vec<WorkerSearchHit> {
        let Some(base) = &self.base_url else {
            return Vec::new();
        };
        if query.trim().is_empty() || !self.health_check().await {
            return Vec::new();
        }
        let body = serde_json::json!({
            "query": query.trim(),
            "limit": limit.clamp(1, 10),
            "enabled_engines": self.engines,
        });
        for attempt in 0..2 {
            let res = self
                .client
                .post(format!("{}/search", base))
                .json(&body)
                .timeout(Duration::from_secs(15))
                .send()
                .await;
            let Ok(resp) = res else {
                if attempt == 0 {
                    continue;
                }
                return Vec::new();
            };
            if !resp.status().is_success() {
                if attempt == 0 && resp.status().is_server_error() {
                    continue;
                }
                return Vec::new();
            }
            let Ok(bytes) = resp.bytes().await else {
                return Vec::new();
            };
            if bytes.is_empty() || bytes.len() > MAX_EXTRACT_BYTES {
                return Vec::new();
            }
            let Ok(parsed) = serde_json::from_slice::<SearCrawlResp>(&bytes) else {
                return Vec::new();
            };
            // Reject empty extraction results explicitly
            let hits: Vec<WorkerSearchHit> = parsed
                .results
                .into_iter()
                .filter(|h| !h.url.is_empty() && (!h.content.trim().is_empty() || !h.markdown.trim().is_empty()))
                .map(|h| {
                    let snippet_src = if !h.content.trim().is_empty() {
                        &h.content
                    } else {
                        &h.markdown
                    };
                    let snippet: String = snippet_src.chars().take(260).collect();
                    WorkerSearchHit {
                        url: h.url,
                        title: h.title,
                        snippet,
                        engine: "searcrawl".to_string(),
                    }
                })
                .collect();
            if !hits.is_empty() {
                return hits;
            }
        }
        Vec::new()
    }
}
