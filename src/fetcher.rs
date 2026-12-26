use crate::auth::{account_fingerprint, fetch_authenticated_with_playwright, is_session_expired, obtain_session_cookie};
use crate::cache::{EngineCache, FetchedDoc};
use crate::contract::Account;
use crate::ml_bridge::MlBridge;
use crate::search::worker::SearchWorker;
use anyhow::{anyhow, Result};
use base64::Engine as _;
use reqwest::header::{ACCEPT, ACCEPT_LANGUAGE, COOKIE, LAST_MODIFIED, USER_AGENT};
use reqwest::Client;
use std::sync::Arc;
use std::time::Duration;
use url::Url;

const BROWSER_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
const SEC_UA: &str = "LazerSearch research@lazer-search.dev";
const WIKI_UA: &str = "LazerAgentSearch/1.0 (https://github.com/lazer-search; research@lazer-search.dev)";
const MAX_BODY_BYTES: usize = 12 * 1024 * 1024; // 12 MiB cap (large SEC 10-Ks can be several MB)

pub struct Fetcher {
    client: Client,
    cache: Arc<EngineCache>,
    worker: Arc<SearchWorker>,
    ml_bridge: Arc<MlBridge>,
}

impl Fetcher {
    pub fn new(cache: Arc<EngineCache>, worker: Arc<SearchWorker>, ml_bridge: Arc<MlBridge>) -> Self {
        let client = Client::builder()
            .timeout(Duration::from_secs(45))
            .connect_timeout(Duration::from_secs(8))
            .pool_max_idle_per_host(16)
            .build()
            .expect("reqwest client");
        Self {
            client,
            cache,
            worker,
            ml_bridge,
        }
    }

    pub fn client(&self) -> &Client {
        &self.client
    }

    pub fn cache_key(url: &str, account: Option<&Account>) -> String {
        match account {
            Some(acc) if acc.has_credentials() => {
                format!("{}::auth::{}", url, account_fingerprint(url, acc))
            }
            _ => url.to_string(),
        }
    }

    pub async fn fetch(&self, url_str: &str, account: Option<&Account>) -> Result<FetchedDoc> {
        let parsed = Url::parse(url_str).map_err(|_| anyhow!("Invalid URL"))?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err(anyhow!("Only http/https URLs are supported"));
        }

        let cache_key = Self::cache_key(url_str, account);
        if let Some(doc) = self.cache.get_doc(&cache_key) {
            return Ok(doc);
        }

        let host = parsed.host_str().unwrap_or("").to_lowercase();
        let is_sec = host.ends_with("sec.gov");
        let ua = if is_sec {
            SEC_UA
        } else if host.ends_with("wikipedia.org")
            || host.ends_with("wikimedia.org")
            || host.ends_with("wikisource.org")
        {
            WIKI_UA
        } else {
            BROWSER_UA
        };

        // Obtain auth cookie if account credentials are supplied for this origin.
        let mut cookie_hdr: Option<String> = None;
        let mut authenticated = false;
        if let Some(acc) = account {
            if acc.has_credentials() {
                if let Some(c) = obtain_session_cookie(url_str, acc, &self.cache).await {
                    cookie_hdr = Some(c);
                    authenticated = true;
                }
            }
        }

        let doc = self
            .fetch_once(url_str, ua, cookie_hdr.as_deref(), authenticated)
            .await;

        let mut doc = match doc {
            Ok(d) => d,
            Err(e) => {
                // Fallback to primp TLS-impersonated fetch if no auth account was needed
                if !authenticated {
                    if let Ok(d2) = self.fetch_via_primp(url_str).await {
                        self.cache.put_doc(cache_key, d2.clone());
                        return Ok(d2);
                    }
                }
                return Err(e);
            }
        };

        // If blocked by TLS fingerprinting or Cloudflare JS challenge on public sites (no account, not SEC), retry via primp!
        let cf_challenge = is_cloudflare_challenge(&doc.bytes);
        if !authenticated && !is_sec && (cf_challenge || matches!(doc.status, 403 | 406 | 429 | 503)) {
            if let Ok(d2) = self.fetch_via_primp(url_str).await {
                if !is_cloudflare_challenge(&d2.bytes)
                    && (d2.status < 400 || d2.bytes.len() > doc.bytes.len())
                {
                    doc = d2;
                }
            }
        }

        // If STILL blocked by a Cloudflare bot challenge, return explicit blocked error so agents fall back to #2!
        if !authenticated && !is_sec && is_cloudflare_challenge(&doc.bytes) {
            return Err(anyhow!(
                "blocked: target returned a Cloudflare browser challenge (Just a moment...)"
            ));
        }

        // If account was provided and hit a login wall / 401 (expired session!), invalidate cached cookie,
        // try fresh form login, and finally optional Playwright authenticated context if enabled.
        if is_session_expired(doc.login_wall, doc.status) {
            if let Some(acc) = account {
                if acc.has_credentials() {
                    let fp = account_fingerprint(url_str, acc);
                    self.cache.remove_auth_cookie(&fp);
                }
                if !acc.login_url.trim().is_empty() && !acc.username.trim().is_empty() {
                    let mut acc_no_cookie = acc.clone();
                    acc_no_cookie.cookie.clear();
                    if let Some(fresh_cookie) =
                        obtain_session_cookie(url_str, &acc_no_cookie, &self.cache).await
                    {
                        if let Ok(d2) = self
                            .fetch_once(url_str, ua, Some(&fresh_cookie), true)
                            .await
                        {
                            doc = d2;
                        }
                    }
                }
                if doc.login_wall && self.ml_bridge.playwright_enabled() {
                    if let Some(pw_doc) =
                        fetch_authenticated_with_playwright(url_str, acc, &self.ml_bridge).await
                    {
                        if !pw_doc.login_wall {
                            doc = pw_doc;
                        }
                    }
                }
            }
        }

        self.cache.put_doc(cache_key, doc.clone());
        Ok(doc)
    }

    async fn fetch_once(
        &self,
        url_str: &str,
        ua: &str,
        cookie: Option<&str>,
        authenticated: bool,
    ) -> Result<FetchedDoc> {
        let timeout_secs = if url_str.to_lowercase().ends_with(".pdf") || url_str.contains("aclanthology.org") {
            45
        } else {
            18
        };
        let mut req = self
            .client
            .get(url_str)
            .timeout(Duration::from_secs(timeout_secs))
            .header(USER_AGENT, ua)
            .header(
                ACCEPT,
                "text/html,application/xhtml+xml,application/xml;q=0.9,application/pdf;q=0.9,text/plain;q=0.8,*/*;q=0.7",
            )
            .header(ACCEPT_LANGUAGE, "en-US,en;q=0.9");
        if let Some(c) = cookie {
            req = req.header(COOKIE, c);
        }

        let resp = req.send().await?;
        let status = resp.status().as_u16();
        let final_url = resp.url().to_string();
        let content_type = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("text/html")
            .to_string();
        let last_modified = resp
            .headers()
            .get(LAST_MODIFIED)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());

        let mut bytes = Vec::new();
        let mut resp = resp;
        let max_bytes = if url_str.to_lowercase().ends_with(".pdf") || content_type.to_lowercase().contains("pdf") {
            24 * 1024 * 1024
        } else {
            MAX_BODY_BYTES
        };
        while let Some(chunk) = resp.chunk().await? {
            let remaining = max_bytes.saturating_sub(bytes.len());
            if remaining == 0 {
                break;
            }
            bytes.extend_from_slice(&chunk[..chunk.len().min(remaining)]);
        }

        let login_wall = detect_login_wall(url_str, &final_url, status, &content_type, &bytes);

        Ok(FetchedDoc {
            final_url,
            status,
            content_type,
            last_modified,
            bytes,
            login_wall,
            authenticated,
        })
    }

    async fn fetch_via_primp(&self, url_str: &str) -> Result<FetchedDoc> {
        let resp = self.worker.fetch(url_str).await?;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(resp.body_b64.as_bytes())
            .unwrap_or_default();
        let login_wall = detect_login_wall(
            url_str,
            &resp.final_url,
            resp.status,
            &resp.content_type,
            &bytes,
        );
        Ok(FetchedDoc {
            final_url: resp.final_url,
            status: resp.status,
            content_type: resp.content_type,
            last_modified: None,
            bytes,
            login_wall,
            authenticated: false,
        })
    }
}

/// Detect both hard (401/403) and soft (200 OK shell!) login walls.
pub fn detect_login_wall(
    requested_url: &str,
    final_url: &str,
    status: u16,
    content_type: &str,
    bytes: &[u8],
) -> bool {
    if status == 401 || status == 403 {
        // Note: 403 on cloudflare/public sites might be bot block, but check text too
        let sample = String::from_utf8_lossy(&bytes[..bytes.len().min(4000)]).to_lowercase();
        if sample.contains("sign in")
            || sample.contains("log in")
            || sample.contains("login")
            || sample.contains("password")
            || sample.contains("unauthorized")
            || sample.contains("members only")
            || status == 401
        {
            return true;
        }
    }

    // Redirected to a login URL when original wasn't a login URL
    let req_low = requested_url.to_lowercase();
    let fin_low = final_url.to_lowercase();
    if !req_low.contains("login")
        && !req_low.contains("signin")
        && (fin_low.contains("/login")
            || fin_low.contains("/signin")
            || fin_low.contains("/sign-in")
            || fin_low.contains("/auth/login"))
    {
        return true;
    }

    if !content_type.to_lowercase().contains("html") && !content_type.to_lowercase().contains("json")
    {
        return false;
    }

    let sample = String::from_utf8_lossy(&bytes[..bytes.len().min(20_000)]).to_lowercase();

    // Check for soft 200 OK login shell
    let has_password_input = sample.contains("type=\"password\"") || sample.contains("type='password'");
    let has_login_phrase = sample.contains("sign in to continue")
        || sample.contains("log in to continue")
        || sample.contains("sign in to view")
        || sample.contains("log in to view")
        || sample.contains("please sign in")
        || sample.contains("please log in")
        || sample.contains("login required")
        || sample.contains("authentication required")
        || sample.contains("must be logged in")
        || sample.contains("members only")
        || sample.contains("sign in to read");

    // Strip HTML tags to measure actual visible content length
    let text_len = strip_tags_fast(&sample).split_whitespace().count();

    if has_password_input && text_len < 180 {
        return true;
    }
    if has_login_phrase && text_len < 220 {
        return true;
    }
    if has_password_input && has_login_phrase && text_len < 450 {
        return true;
    }

    false
}

fn strip_tags_fast(html: &str) -> String {
    let mut out = String::with_capacity(html.len() / 2);
    let mut in_tag = false;
    for c in html.chars() {
        match c {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out
}

/// Detect Cloudflare / bot-verification JS interstitial pages ("Just a moment...").
pub fn is_cloudflare_challenge(bytes: &[u8]) -> bool {
    if bytes.is_empty() || bytes.len() > 250_000 {
        return false;
    }
    let sample = String::from_utf8_lossy(&bytes[..bytes.len().min(12_000)]).to_lowercase();
    sample.contains("<title>just a moment...</title>")
        || sample.contains("_cf_chl_opt")
        || sample.contains("cf-challenge-running")
        || sample.contains("challenge-error-text")
        || sample.contains("enable javascript and cookies to continue")
        || (sample.contains("checking your browser") && sample.contains("cloudflare"))
}
